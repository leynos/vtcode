//! Prepares, executes and publishes one child-agent run.
//!
//! Split out of the supervising loop so the launch, queue and status paths
//! stay readable: everything here runs inside one dequeued child run, from
//! resolving its runtime to publishing the started runner onto its record.

use super::*;
use crate::core::agent::task::TaskResults;
use crate::subagents::types::{ChildArchivePersistenceFailure, ChildSetupStage};

use crate::subagents::controller_spawn_run::ensure_isolation_worktree;
use crate::subagents::controller_tree::ChildRuntimePublication;

struct PreparedChildExecution {
    spec: SubagentSpec,
    session_id: String,
    parent_session_id: String,
    prompt: String,
    display_label: String,
    background: bool,
    bootstrap_messages: Vec<Message>,
    effective_workspace: PathBuf,
    allow_nested_delegation: bool,
    existing_child_controller: Option<Arc<SubagentController>>,
    child_controller: Option<Arc<SubagentController>>,
    child_cfg: DiapasonConfig,
    child_reasoning_effort: ReasoningEffortLevel,
    archive_metadata: SessionArchiveMetadata,
    archive: SessionArchive,
    runner: Pin<Box<AgentRunner>>,
}

pub(super) struct ResolvedChildRuntime {
    effective_workspace: PathBuf,
    allow_nested_delegation: bool,
    parent_session_id: String,
    resolved_model: ModelId,
    child_reasoning_effort: ReasoningEffortLevel,
    child_cfg: DiapasonConfig,
}

struct ChildArchiveRequest<'a> {
    session_id: &'a str,
    workspace: &'a Path,
    config: &'a DiapasonConfig,
    reasoning_effort: ReasoningEffortLevel,
    parent_session_id: &'a str,
    bootstrap_messages: &'a [Message],
    accepted_prompt: &'a str,
}

struct PreparedChildArchive {
    metadata: SessionArchiveMetadata,
    bootstrap: ThreadBootstrap,
    archive: SessionArchive,
}

/// Before execution the accepted checkpoint owns the prompt. Retain its
/// exact history and pair a fixed status with the underlying diagnostic.
async fn finish_setup_step<T>(
    result: Result<T>,
    stage: ChildSetupStage,
    archive: &mut SessionArchive,
    agent_name: &str,
    previous: &[Message],
    prompt: &str,
) -> Result<T> {
    let error = match result {
        Ok(value) => return Ok(value),
        Err(error) => error.context(stage),
    };
    let accepted = accepted_child_messages(previous, prompt);
    set_archive_classification(archive, Some(ChildTerminalClassification::from_failure(&error)));
    // Progress snapshots may coalesce identical messages. Force a terminal
    // write even though only the classification changed.
    if let Err(archive_error) = persist_child_archive(archive, &accepted, agent_name).await {
        return Err(error.context(report_archive_failure(&archive_error)));
    }
    Err(error)
}

fn accepted_child_messages(previous: &[Message], prompt: &str) -> Vec<Message> {
    let mut accepted = previous.to_vec();
    accepted.push(Message::user(prompt.to_owned()));
    accepted
}

fn set_archive_classification(archive: &mut SessionArchive, classification: Option<ChildTerminalClassification>) {
    let mut metadata = archive.metadata().clone();
    metadata.set_child_terminal_classification(classification);
    archive.replace_metadata(metadata);
}

fn report_archive_failure(archive_error: &anyhow::Error) -> ChildArchivePersistenceFailure {
    tracing::warn!(error_chain_depth = archive_error.chain().count(), "Failed to persist child terminal archive");
    ChildArchivePersistenceFailure
}

impl SubagentController {
    pub(super) fn run_child_once<'a>(
        &'a self,
        child_id: &'a str,
        request: ChildRunRequest,
    ) -> BoxFuture<'a, Result<ChildRunResult>> {
        Box::pin(async move {
            let context = self.begin_child_run(child_id).await?;
            let mut execution = self.prepare_child_execution(child_id, context, request).await?;
            self.attach_nested_controller(child_id, &mut execution).await;
            self.execute_child_task(child_id, execution).await
        })
    }

    fn prepare_child_execution<'a>(
        &'a self,
        child_id: &'a str,
        context: ChildExecutionContext,
        request: ChildRunRequest,
    ) -> BoxFuture<'a, Result<PreparedChildExecution>> {
        Box::pin(async move {
            let runtime = match self.resolve_child_runtime(&context, &request).await {
                Ok(runtime) => runtime,
                Err(error) => {
                    let persisted = self
                        .persist_runtime_setup_failure(child_id, &context, &request.prompt, &error)
                        .await;
                    return Err(match persisted {
                        Ok(()) => error,
                        Err(archive_error) => error.context(report_archive_failure(&archive_error)),
                    });
                }
            };
            let ChildExecutionContext {
                spec,
                session_id,
                bootstrap_messages,
                display_label,
                background,
                existing_child_controller,
                ..
            } = context;
            let ChildRunRequest { prompt, .. } = request;
            let mut archive = Self::prepare_child_archive(ChildArchiveRequest {
                session_id: session_id.as_str(),
                workspace: &runtime.effective_workspace,
                config: &runtime.child_cfg,
                reasoning_effort: runtime.child_reasoning_effort,
                parent_session_id: runtime.parent_session_id.as_str(),
                bootstrap_messages: &bootstrap_messages,
                accepted_prompt: &prompt,
            })
            .await?;
            // The accepted prompt is durable now. Publish its reference before
            // constructing the runner, which can fail without producing a
            // thread handle or reaching the runtime publication below.
            self.record_child_archive(
                child_id,
                &session_id,
                Some(&runtime.child_cfg),
                &archive.archive,
                accepted_child_messages(&bootstrap_messages, &prompt),
            )
            .await?;
            let runner = AgentRunner::new_with_bootstrap(
                agent_type_for_spec(&spec),
                runtime.resolved_model,
                self.config.api_key.clone(),
                runtime.effective_workspace.clone(),
                session_id.clone(),
                RunnerSettings {
                    reasoning_effort: Some(runtime.child_reasoning_effort),
                    verbosity: None,
                },
                None,
                archive.bootstrap,
                Some(runtime.child_cfg.clone()),
                self.config.openai_chatgpt_auth.clone(),
            )
            .await;
            let mut runner = Box::pin(
                finish_setup_step(
                    runner,
                    ChildSetupStage::Runner,
                    &mut archive.archive,
                    &spec.name,
                    &bootstrap_messages,
                    &prompt,
                )
                .await?,
            );
            runner.set_quiet(true);
            runner.set_subagent_mode(true);
            Ok(PreparedChildExecution {
                spec,
                session_id,
                parent_session_id: runtime.parent_session_id,
                prompt,
                display_label,
                background,
                bootstrap_messages,
                effective_workspace: runtime.effective_workspace,
                allow_nested_delegation: runtime.allow_nested_delegation,
                existing_child_controller,
                child_controller: None,
                child_cfg: runtime.child_cfg,
                child_reasoning_effort: runtime.child_reasoning_effort,
                archive_metadata: archive.metadata,
                archive: archive.archive,
                runner,
            })
        })
    }

    /// Resolves the workspace, model and configuration one child run executes
    /// with.
    ///
    /// Visible to this module's tests so the isolation refusal can be pinned at
    /// the resolution the run actually uses, rather than on a helper alone.
    pub(super) async fn resolve_child_runtime(
        &self,
        context: &ChildExecutionContext,
        request: &ChildRunRequest,
    ) -> Result<ResolvedChildRuntime> {
        // A worktree-isolated child executes and archives against its own root.
        // The record is read once when the run begins, so the checkout can
        // still be reclaimed between that read and this point: a refused
        // launch clears the path, and an operator can remove it. Falling back
        // to the parent workspace would run the task outside the isolation its
        // spec demands, so the run fails closed instead.
        ensure_isolation_worktree(&context.spec, context.worktree_path.as_deref(), context.session_id.as_str())
            .context(ChildSetupStage::Isolation)?;
        let effective_workspace = context
            .worktree_path
            .clone()
            .unwrap_or_else(|| self.config.workspace_root.clone());
        let allow_nested_delegation = !context.spec.is_read_only()
            && self.config.depth.saturating_add(2) <= self.config.vt_cfg.subagents.max_depth;
        let (resolved_model, child_reasoning_effort, child_cfg) = prepare_child_runtime_config(
            &self.config.vt_cfg,
            &context.spec,
            self.config.parent_model.as_str(),
            self.config.parent_provider.as_str(),
            self.config.parent_reasoning_effort,
            request.max_turns,
            request.model_override.as_deref(),
            request.reasoning_override.as_deref(),
            allow_nested_delegation,
            resolve_effective_subagent_model,
        )
        .context(ChildSetupStage::Runtime)?;
        Ok(ResolvedChildRuntime {
            effective_workspace,
            allow_nested_delegation,
            // Attribute the run to the record's own parent thread rather than
            // this controller's parent; a nested controller serves several
            // parent threads and must not re-attribute their children.
            parent_session_id: context.parent_thread_id.clone(),
            resolved_model,
            child_reasoning_effort,
            child_cfg,
        })
    }

    async fn persist_runtime_setup_failure(
        &self,
        child_id: &str,
        context: &ChildExecutionContext,
        prompt: &str,
        error: &anyhow::Error,
    ) -> Result<()> {
        let mut archive = if let Some(listing) = find_session_by_identifier(&context.session_id).await? {
            SessionArchive::resume_from_listing(&listing, listing.snapshot.metadata.clone())
        } else {
            // The workspace identifies the owner's history here. A missing
            // checkout never becomes a runnable parent-workspace child.
            let workspace = context.worktree_path.as_deref().unwrap_or(&self.config.workspace_root);
            let metadata = build_subagent_archive_metadata(
                workspace,
                "unresolved",
                "unresolved",
                self.config.vt_cfg.agent.theme.as_str(),
                self.config.parent_reasoning_effort.as_str(),
                &context.parent_thread_id,
                !context.bootstrap_messages.is_empty(),
            );
            SessionArchive::new_with_identifier(metadata, context.session_id.clone()).await?
        };
        set_archive_classification(&mut archive, Some(ChildTerminalClassification::from_failure(error)));
        let accepted = accepted_child_messages(&context.bootstrap_messages, prompt);
        let _path = persist_child_archive(&archive, &accepted, &context.spec.name).await?;
        self.record_child_archive(child_id, &context.session_id, None, &archive, accepted)
            .await
    }

    async fn prepare_child_archive(request: ChildArchiveRequest<'_>) -> Result<PreparedChildArchive> {
        let metadata = build_subagent_archive_metadata(
            request.workspace,
            request.config.agent.default_model.as_str(),
            request.config.agent.provider.as_str(),
            request.config.agent.theme.as_str(),
            request.reasoning_effort.as_str(),
            request.parent_session_id,
            !request.bootstrap_messages.is_empty(),
        );
        let bootstrap = ThreadBootstrap::new(Some(metadata.clone())).with_messages(request.bootstrap_messages.to_vec());
        let archive = if let Some(listing) = find_session_by_identifier(request.session_id).await? {
            SessionArchive::resume_from_listing(&listing, metadata.clone())
        } else {
            SessionArchive::new_with_identifier(metadata.clone(), request.session_id.to_string()).await?
        };
        // Persist acceptance before prompt, tool and memory preparation can fail.
        // Keep the bootstrap unchanged so execute_task submits the prompt only once.
        checkpoint_subagent_archive_start(&archive, request.bootstrap_messages, request.accepted_prompt).await?;
        Ok(PreparedChildArchive { metadata, bootstrap, archive })
    }

    async fn record_child_archive(
        &self,
        child_id: &str,
        session_id: &str,
        child_cfg: Option<&DiapasonConfig>,
        archive: &SessionArchive,
        accepted: Vec<Message>,
    ) -> Result<()> {
        let mut state = self.state.write().await;
        let record = state
            .children
            .get_mut(child_id)
            .ok_or_else(|| anyhow!("Unknown subagent id {child_id}"))?;
        if record.session_id != session_id || record.closed || record.status.is_terminal() {
            bail!("Subagent {child_id} was closed or replaced before its archive could be linked");
        }
        // Prefer the accepted checkpoint over a previous turn's live handle.
        // Publish the new runner only after all fallible setup has succeeded.
        record.thread_handle = None;
        record.stored_messages = accepted;
        record.archive_metadata = Some(archive.metadata().clone());
        record.archive_path = Some(archive.path().to_path_buf());
        record.transcript_path = record.archive_path.clone();
        if let Some(child_cfg) = child_cfg {
            record.effective_config = Some(child_cfg.clone());
        }
        Ok(())
    }

    async fn child_controller_for(
        &self,
        child_id: &str,
        execution: &mut PreparedChildExecution,
    ) -> Option<Arc<SubagentController>> {
        if !execution.allow_nested_delegation {
            return None;
        }
        if let Some(controller) = execution.existing_child_controller.take() {
            return Some(controller);
        }

        // Child-scoped controllers keep grandchildren reachable across resumes
        // while preventing nested background subprocesses from escaping.
        let nested_config = SubagentControllerConfig {
            workspace_root: execution.effective_workspace.clone(),
            parent_session_id: execution.session_id.clone(),
            parent_model: execution.child_cfg.agent.default_model.clone(),
            parent_provider: execution.child_cfg.agent.provider.clone(),
            parent_reasoning_effort: execution.child_reasoning_effort,
            api_key: self.config.api_key.clone(),
            vt_cfg: execution.child_cfg.clone(),
            openai_chatgpt_auth: self.config.openai_chatgpt_auth.clone(),
            depth: self.config.depth.saturating_add(1),
            workspace_gated: self.config.workspace_gated,
            exec_sessions: self.config.exec_sessions.clone(),
            output_reader: None,
            pty_manager: self.config.pty_manager.clone(),
            managed_background_runtime: true,
            lock_scope: None,
        };
        match SubagentController::new(nested_config).await {
            Ok(mut controller) => {
                controller
                    .inherit_tree_context(self, execution.parent_session_id.as_str())
                    .await;
                Some(Arc::new(controller))
            }
            Err(err) => {
                // Fail closed: without a controller the child keeps the current
                // non-nested toolset and cannot delegate.
                tracing::warn!(
                    child_id,
                    error = %err,
                    "Failed to create nested subagent controller; child delegation disabled"
                );
                None
            }
        }
    }

    async fn attach_nested_controller(&self, child_id: &str, execution: &mut PreparedChildExecution) {
        let child_controller = self.child_controller_for(child_id, execution).await;
        execution.child_controller = child_controller;
        if let Some(controller) = execution.child_controller.as_ref() {
            controller.set_parent_messages(&execution.bootstrap_messages).await;
            execution.runner.set_subagent_controller(controller.clone());
        }
    }

    async fn record_child_runtime(
        &self,
        child_id: &str,
        execution: &PreparedChildExecution,
    ) -> Result<ThreadRuntimeHandle> {
        let thread_handle = execution.runner.thread_handle();
        // Publish the accepted prompt even if task setup cannot open the
        // canonical store. This only seeds the live snapshot. Execution still
        // builds the submitted conversation from the original bootstrap.
        thread_handle.replace_messages(accepted_child_messages(&execution.bootstrap_messages, &execution.prompt));
        self.publish_child_runtime_guarded(
            child_id,
            ChildRuntimePublication {
                archive_metadata: execution.archive_metadata.clone(),
                archive_path: execution.archive.path().to_path_buf(),
                effective_config: execution.child_cfg.clone(),
                thread_handle: thread_handle.clone(),
                child_controller: execution.child_controller.clone(),
            },
            execution.parent_session_id.as_str(),
        )
        .await?;
        // A test that must observe this capture itself cannot rely on the
        // status change that precedes it: the record is reopened and stamped
        // before the resumed execution publishes its runtime, so the earlier
        // configuration would satisfy a status-only wait.
        #[cfg(test)]
        runtime_capture_witness::observe_capture(&self.state);
        Ok(thread_handle)
    }

    /// Publishes a child run's runtime onto its record.
    ///
    /// The controller attachment is validated first. A record that already
    /// names a different controller rejects it, and recording the archive and
    /// thread handle before that check would leave the record describing a
    /// runner that never started: the call fails, yet the record claims an
    /// archive path, an effective config and a live thread.
    pub(crate) fn publish_child_runtime(
        state: &mut ControllerState,
        child_id: &str,
        runtime: ChildRuntimePublication,
    ) -> Result<()> {
        if let Some(controller) = runtime.child_controller {
            Self::attach_child_controller_to_state(state, child_id, controller)?;
        }
        let record = state
            .children
            .get_mut(child_id)
            .ok_or_else(|| anyhow!("Unknown subagent id {child_id}"))?;
        record.archive_metadata = Some(runtime.archive_metadata);
        record.archive_path = Some(runtime.archive_path);
        record.effective_config = Some(runtime.effective_config);
        record.thread_handle = Some(runtime.thread_handle);
        Ok(())
    }

    async fn run_child_start_hook(
        &self,
        child_id: &str,
        execution: &PreparedChildExecution,
        thread_handle: &ThreadRuntimeHandle,
    ) {
        if let Some(hooks) = self.lifecycle_hooks.as_ref()
            && let Err(err) = hooks
                .run_subagent_start(
                    execution.parent_session_id.as_str(),
                    thread_handle.thread_id().as_str(),
                    execution.spec.name.as_str(),
                    &execution.display_label,
                    execution.background,
                    SubagentStatus::Running.as_str(),
                    Some(execution.archive.path()),
                )
                .await
        {
            tracing::warn!(
                child_id,
                error = %err,
                "Failed to run subagent start hooks"
            );
        }
    }

    fn execute_child_task<'a>(
        &'a self,
        child_id: &'a str,
        execution: PreparedChildExecution,
    ) -> BoxFuture<'a, Result<ChildRunResult>> {
        Box::pin(async move {
            let mut execution = execution;
            // Fail closed on tool exposure: only expose the delegation tools when
            // the child-scoped controller is actually attached. If controller
            // creation failed the child keeps the non-nested toolset even though
            // its config deny-list may omit the delegation tools.
            let nested_tools_enabled = execution.allow_nested_delegation && execution.child_controller.is_some();
            let filtered_tools = filter_child_tools(
                &execution.spec,
                finish_setup_step(
                    execution.runner.build_universal_tools().await,
                    ChildSetupStage::Tools,
                    &mut execution.archive,
                    &execution.spec.name,
                    &execution.bootstrap_messages,
                    &execution.prompt,
                )
                .await?,
                execution.spec.is_read_only(),
                nested_tools_enabled,
            );
            let allowed_tools = filtered_tools
                .iter()
                .map(|tool| tool.function_name().to_string())
                .collect::<Vec<_>>();
            execution.runner.set_tool_definitions_override(filtered_tools);
            execution.runner.enable_full_auto(&allowed_tools).await;

            let memory_appendix = load_memory_appendix_async(
                &self.config.workspace_root,
                execution.spec.name.as_str(),
                execution.spec.memory,
            )
            .await;
            let memory_appendix = finish_setup_step(
                memory_appendix,
                ChildSetupStage::Memory,
                &mut execution.archive,
                &execution.spec.name,
                &execution.bootstrap_messages,
                &execution.prompt,
            )
            .await?;
            let thread_handle = self.record_child_runtime(child_id, &execution).await?;
            self.run_child_start_hook(child_id, &execution, &thread_handle).await;
            let mut task = Task::new(
                format!("subagent-{}", execution.spec.name),
                format!("Subagent {}", execution.spec.name),
                execution.prompt,
            );
            task.instructions = Some(compose_subagent_instructions(&execution.spec, memory_appendix));

            let task_result = Box::pin(execution.runner.execute_task(&task, &[])).await;
            let messages = execution.runner.session_messages();
            self.finalize_child_task(child_id, task_result, &mut execution.archive, messages, &execution.spec.name)
                .await
        })
    }

    pub(super) async fn finalize_child_task(
        &self,
        child_id: &str,
        task_result: Result<TaskResults>,
        archive: &mut SessionArchive,
        messages: Vec<Message>,
        agent_name: &str,
    ) -> Result<ChildRunResult> {
        // Persist the same typed classification as live status before
        // publishing a terminal record.
        let classification = match &task_result {
            Ok(task) => ChildTerminalClassification::from_outcome(&task.outcome),
            Err(error) => Some(ChildTerminalClassification::from_failure(error)),
        };
        set_archive_classification(archive, classification);
        let archive_result = persist_child_archive(archive, &messages, agent_name).await;
        let (results, transcript_path, archive_warning) = match (task_result, archive_result) {
            (Ok(results), Ok(path)) => (results, path, None),
            (Ok(results), Err(archive_error)) => (results, None, Some(report_archive_failure(&archive_error))),
            (Err(execution_error), Ok(path)) => {
                let mut state = self.state.write().await;
                if let Some(record) = state.children.get_mut(child_id) {
                    record.transcript_path = path;
                    record.stored_messages = messages;
                }
                return Err(execution_error);
            }
            (Err(execution_error), Err(archive_error)) => {
                return Err(execution_error.context(report_archive_failure(&archive_error)));
            }
        };

        Ok(ChildRunResult {
            messages,
            summary: if results.summary.trim().is_empty() {
                results.outcome.description()
            } else {
                results.summary
            },
            outcome: results.outcome,
            transcript_path,
            archive_warning,
        })
    }
}

#[cfg(test)]
mod acceptance_tests {
    use super::*;
    use crate::subagents::controller_helpers::load_session_listing;
    use crate::utils::session_archive::{clear_sessions_dir_override_for_tests, override_sessions_dir_for_tests};

    struct ResetSessions;

    impl Drop for ResetSessions {
        fn drop(&mut self) {
            clear_sessions_dir_override_for_tests();
        }
    }

    #[tokio::test]
    #[serial_test::serial(session_dir_override)]
    async fn accepted_task_survives_memory_setup_failure_without_double_bootstrap() -> Result<()> {
        let workspace = tempfile::tempdir()?;
        let sessions = tempfile::tempdir()?;
        override_sessions_dir_for_tests(sessions.path());
        let _reset = ResetSessions;
        let previous = [Message::user("earlier turn".to_owned())];
        let prepared = SubagentController::prepare_child_archive(ChildArchiveRequest {
            session_id: "accepted-task-checkpoint",
            workspace: workspace.path(),
            config: &DiapasonConfig::default(),
            reasoning_effort: ReasoningEffortLevel::Low,
            parent_session_id: "parent",
            bootstrap_messages: &previous,
            accepted_prompt: "accepted request",
        })
        .await?;
        assert_eq!(prepared.bootstrap.messages.len(), 1);
        let path = prepared.archive.path().to_path_buf();
        let blocked = workspace.path().join("regular-file");
        std::fs::write(&blocked, "cannot contain memory files")?;
        let result =
            load_memory_appendix_async(&blocked, "worker", Some(diapason_config::SubagentMemoryScope::Project)).await;
        assert!(result.is_err());
        drop(prepared);
        let listing = load_session_listing(&path).await?;
        let texts: Vec<_> = listing
            .snapshot
            .messages
            .iter()
            .map(|message| message.content.as_text())
            .collect();
        assert_eq!(texts, ["earlier turn", "accepted request"]);
        Ok(())
    }
}
