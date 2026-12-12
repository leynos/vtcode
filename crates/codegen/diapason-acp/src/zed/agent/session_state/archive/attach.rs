//! Rebuilding a live session from an archived listing.
//!
//! A listing is repaired before it is handed out, checkpointed with required
//! durability when recovery changed it, and only then registered.
use anyhow::Context;
use diapason_core::core::threads::ThreadBootstrap;
use diapason_core::hooks::SessionStartTrigger;
use diapason_core::metrics::ToolRecoveryEvent;
use diapason_core::utils::session_archive::{SessionListing, history_persistence_enabled};
use std::path::Path;
use std::sync::Arc;
use tracing::warn;

use crate::acp;
use crate::zed::agent::log_suppressed_error;
use crate::zed::agent::session_state::{SessionHandleBootstrap, ZedAgent};
use crate::zed::session::AcpSessionWorkspace;
use crate::zed::types::{SessionHandle, lock_poison_error};

use super::{
    CheckpointDurability, CheckpointFailure, RequiredCheckpointError, SessionArchiveCheckpointReader, WorkspaceMatch,
    canonical_workspace_match, checkpoint_failure_label, repair_archived_tool_calls, session_listing_workspace_match,
    trace_storage_operation,
};

impl ZedAgent {
    /// Rebuilds a thread from an archived listing and registers it.
    ///
    /// Interrupted tool calls are staged before the thread is handed out, and
    /// the repaired history is checkpointed when recovery changed it.
    async fn attach_thread_from_archive(
        &self,
        session_id: &acp::SessionId,
        identifier: &str,
        workspace: &AcpSessionWorkspace,
    ) -> anyhow::Result<SessionHandle> {
        trace_storage_operation("archive_attach", async {
            let resume_lock = self.resume_lock(session_id)?;
            let _resume_guard = resume_lock.lock().await;
            // Another attempt may have registered the session while this one
            // waited for the lock; reuse its result instead of repairing twice.
            if let Some(existing) = self.session_handle(session_id)? {
                return Ok(existing);
            }
            let listing = self
                .repository
                .find(identifier)
                .await?
                .ok_or_else(|| anyhow::anyhow!("unknown archived session '{identifier}'"))?;
            // The attach path carries the whole resumed session (controller,
            // history repair and background ownership) in its future, which is
            // far too large to keep inline in every caller's frame.
            Box::pin(self.attach_thread_from_listing_locked(session_id, workspace, listing)).await
        })
        .await
    }

    /// Attach an already-loaded archive listing as a live ACP session.
    ///
    /// The listing's own identifier names the session, so callers cannot
    /// attach a listing under a name that does not match its archive path.
    /// Concurrent attempts for the same session are serialized so only one
    /// repairs and registers it.
    pub(in crate::zed::agent::session_state) async fn attach_thread_from_listing(
        &self,
        session_id: &acp::SessionId,
        workspace: &AcpSessionWorkspace,
        listing: SessionListing,
    ) -> anyhow::Result<SessionHandle> {
        let resume_lock = self.resume_lock(session_id)?;
        let _resume_guard = resume_lock.lock().await;
        if let Some(existing) = self.session_handle(session_id)? {
            return Ok(existing);
        }
        // Boxed for the same reason as the archive path: the resumed-session
        // future is far too large to keep inline in every caller's frame.
        Box::pin(self.attach_thread_from_listing_locked(session_id, workspace, listing)).await
    }

    /// Attaches a listing while the caller already holds the per-session lock.
    async fn attach_thread_from_listing_locked(
        &self,
        session_id: &acp::SessionId,
        workspace: &AcpSessionWorkspace,
        mut listing: SessionListing,
    ) -> anyhow::Result<SessionHandle> {
        let identifier = listing.identifier();
        let identifier = identifier.as_str();
        let workspace_match = session_listing_workspace_match(&listing, workspace.path())
            .with_context(|| format!("resolving workspace ownership for archived session '{identifier}'"))?;
        anyhow::ensure!(
            workspace_match == WorkspaceMatch::Matches,
            "archived session '{identifier}' belongs to a different workspace"
        );
        let preserved_turn_diagnostics = listing
            .snapshot
            .progress
            .as_ref()
            .and_then(|progress| progress.turn_diagnostics.clone());
        // Capture the on-disk revision before in-memory recovery changes the listing.
        let archive = self.repository.resume(&listing, listing.snapshot.metadata.clone());
        let recovery = repair_archived_tool_calls(&mut listing).map_err(|error| {
            self.recovery_metrics().record_tool_recovery(ToolRecoveryEvent::AmbiguousHistory);
            warn!(session_id = %session_id, tool_recovery_outcome = "ambiguous_history_rejected",
                  "Rejected archived ACP session with ambiguous tool-result history");
            anyhow::anyhow!("Archived ACP session has ambiguous tool-result history and was not resumed; inspect the archive before continuing: {error}")
        })?;
        let thread = self
            .thread_manager
            .start_thread_with_identifier(identifier, ThreadBootstrap::from_listing(listing));
        // The workspace runtime loads the background ledger for its restore,
        // and that restore takes only ownerless rows. A row this session
        // launched must carry its owner before that load, or it is relaunched
        // here as workspace work instead of being adopted by this session.
        let background_owner_migration_failed = self.migrate_resumed_background_owners(workspace, session_id).await;
        // A resumed attach restores nothing before its required history
        // checkpoint: a restored child can outlive an attach that then fails,
        // because the fail-closed path releases the workspace lease but
        // shutdown aborts only tracked children, never restored background
        // children. The workspace controller's restore of ownerless rows is
        // therefore always deferred, whatever the migration outcome, and this
        // attach releases the debt below once the checkpoint has succeeded and
        // ownership is reconciled. The session controller's own restore is
        // deferred separately for the same reason.
        let workspace_lease = self
            .workspace_runtime_for(workspace, Some(session_id))
            .await
            .context("Failed to initialize archived ACP session workspace")?;
        // Reconcile the workspace controller before the session controller
        // exists. The session controller loads the ledger at construction and
        // restores from its own copy later, so building it first would leave it
        // observing a ledger the workspace controller still holds an ownerless
        // copy of, and that copy may be what a launch or refresh of this
        // attach's scope then acts on.
        let mut workspace_ownership_reconciled = self
            .adopt_workspace_background_owner(workspace_lease.runtime(), session_id)
            .await;
        // The resume-site migration above already wrote every ownerless row
        // this session launched. Only a failed migration leaves the controller
        // construction to retry it; the restore still stays deferred until the
        // required checkpoint below.
        let (subagent_controller, owner_migration_unresolved) = self
            .build_session_subagent_controller_with_owner_migration(
                workspace_lease.runtime(),
                session_id,
                true,
                background_owner_migration_failed,
            )
            .await;
        // The controller construction above retries a failed resume-site
        // migration, and that retry can write owners after the workspace
        // controller loaded its copy. Adopt again so the workspace controller
        // drops the ownerless copies of every row the retry now owns; a release
        // computed from the first adoption would let the workspace restore
        // relaunch them beside the session's own restore.
        if background_owner_migration_failed {
            workspace_ownership_reconciled = self
                .adopt_workspace_background_owner(workspace_lease.runtime(), session_id)
                .await;
        }
        // Kept past the lease's move into the handle: the deferred workspace
        // restore is released and claimed on the runtime below, after the
        // required checkpoint. Holding the runtime rather than the lease is
        // deliberate — the lease is what keeps the runtime alive for the
        // session, and the runtime alone is what the debt lives on.
        let workspace_runtime = workspace_lease.runtime().clone();
        let handle = self.build_session_handle(
            thread,
            SessionHandleBootstrap {
                subagent_controller: subagent_controller.clone(),
                session_id: session_id.clone(),
                archive: Some(archive),
                trigger: SessionStartTrigger::Resume,
                workspace_runtime: Some(Arc::clone(&workspace_runtime)),
                workspace_lease: Some(workspace_lease),
            },
        );
        if recovery.truncated_prefix > 0 {
            warn!(
                session_id = %session_id,
                truncated_results = recovery.truncated_prefix,
                "Archived ACP session prefix was truncated; leading tool results have no retained request"
            );
        }
        if recovery.history_changed() {
            let metrics = self.recovery_metrics();
            metrics.record_tool_recovery_events(ToolRecoveryEvent::InterruptedCall, recovery.repaired_calls);
            metrics.record_tool_recovery_events(ToolRecoveryEvent::RelocatedResult, recovery.relocated_calls);
            if let Err(error) = self
                .checkpoint_session_with_turn_diagnostics(
                    &handle,
                    preserved_turn_diagnostics,
                    CheckpointDurability::Required,
                    &recovery.evidence,
                    &SessionArchiveCheckpointReader,
                )
                .await
            {
                metrics.record_tool_recovery(ToolRecoveryEvent::CheckpointFailure);
                let error_category = checkpoint_failure_label(&error);
                if let Err(cleanup_error) = handle.release_workspace_lease().await {
                    // Neither chain is logged: both can name archive or
                    // workspace paths, so only bounded categories and depths
                    // are reported.
                    warn!(
                        session_id = %session_id,
                        operation = "archive_attach",
                        error_category = "workspace_lease_cleanup_failed",
                        error_chain_depth = cleanup_error.chain().count(),
                        "Failed to release ACP workspace lease after repaired history checkpoint failed"
                    );
                }
                warn!(
                    session_id = %session_id,
                    operation = "archive_attach",
                    error_category,
                    error_chain_depth = error.chain().count(),
                    repaired_calls = recovery.repaired_calls,
                    relocated_calls = recovery.relocated_calls,
                    "Failed to persist repaired ACP tool-call history"
                );
                // The caller and client see only the bounded category, so a
                // storage cause cannot leak an archive path. A retention cause
                // reports counts rather than storage detail, so it stays in
                // the chain for diagnostics.
                let bounded = format!("Failed to persist repaired ACP tool-call history: {error_category}");
                let retention_dropped = error
                    .downcast_ref::<RequiredCheckpointError>()
                    .is_some_and(|required| required.failure() == CheckpointFailure::RetentionDropped);
                // A failed attach releases its lease, but not the blocker it
                // recorded when it deferred the shared restore. Once ownership
                // is reconciled nothing is left to protect, so the runtime must
                // not stay blocked for every other session that acquires it.
                // A row that is still ownerless keeps the blocker, and a later
                // resume of this session reconciles it.
                if !owner_migration_unresolved && workspace_ownership_reconciled {
                    workspace_runtime.release_background_restore(session_id.0.as_ref());
                }
                return Err(if retention_dropped {
                    error.context(bounded)
                } else {
                    anyhow::anyhow!(bounded)
                });
            }
            metrics.record_tool_recovery(ToolRecoveryEvent::RepairedArchive);
            warn!(
                session_id = %session_id,
                repaired_calls = recovery.repaired_calls,
                relocated_calls = recovery.relocated_calls,
                "Repaired unresolved tool calls while loading durable ACP session"
            );
        }
        // Ownership is now as reconciled as this attach can make it: the
        // migration ran, the workspace controller adopted what it still held
        // ownerless, and the session controller retried the migration when the
        // first run failed. A deferred workspace restore is payable only when
        // both the migration and that adoption resolved; while any row this
        // session launched is still ownerless, or the workspace controller
        // still holds an ownerless copy of one, the debt stays blocked by this
        // session and the runtime passes it to a later attach of this session —
        // the only caller that can show these rows now carry their owner.
        // Releasing the debt is all that happens here — the restore itself runs
        // below, after the required checkpoint, so a deferred restore and a
        // session-owned one share the same deadline and neither can start a
        // child an attach that later fails would leave running.
        if owner_migration_unresolved || !workspace_ownership_reconciled {
            // Record this session as an unresolved owner. Another session's
            // success must not make the shared restore payable while rows this
            // session launched are still ownerless.
            workspace_runtime.block_background_restore(session_id.0.as_ref());
        } else {
            workspace_runtime.release_background_restore(session_id.0.as_ref());
        }
        // Restoring background sub-agents must stay after the required
        // checkpoint above and before registration. A restored child can
        // outlive a failed attach, because the fail-closed path releases the
        // workspace lease but shutdown aborts only tracked children, never
        // restored background children. It must also precede registration:
        // registration's concurrent-existing branch releases this handle's
        // lease, after which the restored controller must already own its work.
        //
        // The workspace-scope restore comes first because it is the older
        // debt: it was deferred before this attach built the session
        // controller, and a workspace restore that ran after a session restore
        // could relaunch a row this session had just restored work for. It is
        // claimed, so at most one acquisition runs it at a time, and a failed
        // pass keeps it owed for a later attempt.
        self.run_owed_workspace_background_restore(&workspace_runtime).await;
        if let Some(controller) = subagent_controller.as_deref() {
            // The restore future carries the whole restore pass, which is large
            // enough to trip `clippy::large_futures` in the attach future that
            // holds it; boxing it here keeps the enclosing state machine small.
            let restore = crate::zed::agent::optional_setup::restore_acp_session_background_subagents(
                controller,
                self.vt_config.as_deref(),
                workspace.path(),
            );
            let outcome = Box::pin(restore).await;
            crate::zed::agent::optional_setup::report_optional_setup_outcome("background subagent restore", &outcome);
        }
        if let Some(existing) = self.register_resumed_session(session_id, &handle).await? {
            return Ok(existing);
        }
        Ok(handle)
    }

    /// Publish a resumed session, returning any handle registered concurrently.
    ///
    /// If another task registered the same session first, the existing handle
    /// wins and the newly built handle's workspace lease is released so a
    /// failed load leaves no half-owned runtime.
    async fn register_resumed_session(
        &self,
        session_id: &acp::SessionId,
        handle: &SessionHandle,
    ) -> anyhow::Result<Option<SessionHandle>> {
        let registration = self
            .sessions
            .lock()
            .map_err(|error| lock_poison_error("registering resumed ACP session", error))
            .map(|mut sessions| {
                if let Some(existing) = sessions.get(session_id) {
                    return Some(existing.clone());
                }
                let replaced = sessions.insert(session_id.clone(), handle.clone());
                debug_assert!(replaced.is_none(), "resumed session registration must not replace a handle");
                None
            });
        let existing = match registration {
            Ok(existing) => existing,
            Err(error) => {
                if let Err(cleanup_error) = handle.release_workspace_lease().await {
                    log_suppressed_error(&cleanup_error, "archive_attach", "workspace_lease_cleanup_failed");
                    warn!(
                        operation = "archive_attach",
                        error_category = "workspace_lease_cleanup_failed",
                        "Failed to release ACP workspace lease after resumed session registration failed"
                    );
                }
                return Err(error);
            }
        };
        if existing.is_some()
            && let Err(cleanup_error) = handle.release_workspace_lease().await
        {
            log_suppressed_error(&cleanup_error, "archive_attach", "workspace_lease_cleanup_failed");
            warn!(
                operation = "archive_attach",
                error_category = "workspace_lease_cleanup_failed",
                "Failed to release ACP workspace lease for a concurrently registered resumed session"
            );
        }
        Ok(existing)
    }

    pub(in crate::zed::agent::session_state) async fn attach_or_get_session(
        &self,
        session_id: &acp::SessionId,
        workspace: &AcpSessionWorkspace,
    ) -> anyhow::Result<SessionHandle> {
        if let Some(session) = self.session_handle(session_id)? {
            let stored_workspace = session
                .data
                .lock()
                .map_err(|error| lock_poison_error("checking workspace ownership of active ACP session", error))?
                .thread
                .metadata()
                .map(|metadata| metadata.workspace_path)
                .ok_or_else(|| anyhow::anyhow!("active session has no stored workspace path"))?;
            let workspace_match = canonical_workspace_match(Path::new(&stored_workspace), workspace.path())
                .with_context(|| format!("resolving workspace ownership for active session '{session_id}'"))?;
            anyhow::ensure!(
                workspace_match == WorkspaceMatch::Matches,
                "active session belongs to a different workspace"
            );
            return Ok(session);
        }

        anyhow::ensure!(history_persistence_enabled(), "durable session history is disabled");

        self.attach_thread_from_archive(session_id, session_id.0.as_ref(), workspace)
            .await
    }
}
