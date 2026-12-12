//! Builds and persists finalized and in-progress session archive snapshots.
use super::super::{
    SessionMessage, SessionProgress, SessionProgressArgs, SessionProgressPersistenceStatus, SessionSnapshot,
    apply_session_retention_best_effort, clean_transcript_lines, history_persistence_enabled,
    prepare_snapshot_for_write, progress_transcript_from_recent_messages,
};
use super::SessionArchive;
use crate::config::constants::defaults;
use crate::core::agent::snapshots::SnapshotTurnDiagnostics;
use crate::telemetry::perf::PerfSpan;
use crate::utils::error_log_collector::{ErrorLogEntry, drain_error_logs};
use crate::utils::session_transcript_norm::normalize_distinct_tools_for_summary;
use anyhow::{Context, Result};
use chrono::Utc;
use diapason_commons::DiapasonPaths;
#[cfg(test)]
use diapason_commons::fs::write_private_json_file;
use fs2::FileExt;
use serde::Serialize;
use std::fs::OpenOptions;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

struct SessionSnapshotContent {
    total_messages: usize,
    distinct_tools: Vec<String>,
    transcript: Vec<String>,
    messages: Vec<SessionMessage>,
    progress: Option<SessionProgress>,
}

/// Revision captured alongside the source history, before another writer can
/// advance the archive while that history is converted into a checkpoint.
pub struct ArchiveRevision {
    archive_path: PathBuf,
    snapshot: Option<SessionSnapshot>,
}

/// A compacted checkpoint bound to the archive revision observed at preparation.
/// The revision is never serialized into the archive payload.
pub struct PreparedCheckpoint {
    archive_path: PathBuf,
    snapshot: SessionSnapshot,
    expected_revision: Option<SessionSnapshot>,
}

impl PreparedCheckpoint {
    /// Exact repository location this checkpoint is allowed to replace.
    pub fn archive_path(&self) -> &Path {
        &self.archive_path
    }

    /// Revision this checkpoint is allowed to replace.
    pub fn expected_revision(&self) -> Option<&SessionSnapshot> {
        self.expected_revision.as_ref()
    }

    /// Consume the compacted archive payload when a caller needs to inspect ownership.
    pub fn into_snapshot(self) -> SessionSnapshot {
        self.snapshot
    }
}

impl Deref for PreparedCheckpoint {
    type Target = SessionSnapshot;

    fn deref(&self) -> &Self::Target {
        &self.snapshot
    }
}

fn write_private_json_file_sync<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let contents = serde_json::to_vec_pretty(value).context("failed to serialize private session archive")?;
    DiapasonPaths::write_private_file_atomic(path, &contents).context("failed to write private session archive")?;
    // File sync covers the bytes. Persist the directory entry as well on
    // Unix. A failure after rename is uncertain and must reach the caller.
    #[cfg(unix)]
    {
        let parent = path
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        std::fs::File::open(parent)
            .and_then(|directory| directory.sync_all())
            .context("could not sync session archive directory after replacement")?;
    }
    Ok(())
}

#[cfg(test)]
async fn write_private_json_file_async<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    write_private_json_file(path, value)
        .await
        .context("failed to write private session archive")
}

impl SessionArchive {
    /// Seed the accumulator from diagnostics an earlier run persisted.
    ///
    /// Resuming reopens the existing archive path, and the next snapshot
    /// overwrites it. Seeding keeps diagnostics captured before the resume from
    /// being erased by that overwrite.
    pub(super) fn seed_diagnostics(&self, entries: &[ErrorLogEntry]) {
        let mut accumulator = match self.diagnostics.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        accumulator.merge(entries.iter().cloned());
    }

    /// Drain newly captured diagnostics into this archive's accumulator.
    ///
    /// Every snapshot overwrites the same archive file, so a diagnostic that
    /// was drained by an earlier progress write would otherwise disappear from
    /// the final archive. Accumulating keeps the whole session's diagnostics in
    /// each snapshot.
    fn accumulate_diagnostics(&self) -> Vec<ErrorLogEntry> {
        let drained = drain_error_logs();
        let mut accumulator = match self.diagnostics.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        accumulator.merge(drained);
        accumulator.entries()
    }

    fn build_snapshot(&self, content: SessionSnapshotContent) -> SessionSnapshot {
        SessionSnapshot {
            metadata: self.metadata.clone(),
            started_at: self.started_at,
            ended_at: Utc::now(),
            total_messages: content.total_messages,
            distinct_tools: content.distinct_tools,
            transcript: content.transcript,
            messages: content.messages,
            progress: content.progress.map(Box::new),
            error_logs: self.accumulate_diagnostics(),
        }
    }

    fn build_progress_snapshot(&self, args: SessionProgressArgs) -> SessionSnapshot {
        let SessionProgressArgs {
            total_messages,
            distinct_tools,
            messages,
            recent_messages,
            turn_number,
            token_usage,
            max_context_tokens,
            loaded_skills,
            turn_diagnostics,
        } = args;

        let transcript = progress_transcript_from_recent_messages(&recent_messages);
        let distinct_tools = normalize_distinct_tools_for_summary(&distinct_tools);
        let tool_summaries = distinct_tools.clone();

        self.build_snapshot(SessionSnapshotContent {
            total_messages,
            distinct_tools,
            transcript,
            messages,
            progress: Some(SessionProgress {
                turn_number,
                recent_messages,
                tool_summaries,
                token_usage,
                max_context_tokens,
                loaded_skills: loaded_skills.unwrap_or_default(),
                turn_diagnostics,
            }),
        })
    }

    /// Write a final snapshot and apply archive retention after a successful write.
    pub fn finalize(
        &self,
        transcript: Vec<String>,
        total_messages: usize,
        distinct_tools: Vec<String>,
        messages: Vec<SessionMessage>,
    ) -> Result<PathBuf> {
        self.finalize_with_diagnostics(transcript, total_messages, distinct_tools, messages, None)
    }

    /// Finalize the archive while retaining lightweight diagnostics for the
    /// last turn. The final snapshot still omits the heavy progress history.
    pub fn finalize_with_diagnostics(
        &self,
        transcript: Vec<String>,
        total_messages: usize,
        distinct_tools: Vec<String>,
        messages: Vec<SessionMessage>,
        turn_diagnostics: Option<SnapshotTurnDiagnostics>,
    ) -> Result<PathBuf> {
        let prepared = self.prepare_snapshot_with_revision(|| {
            self.build_snapshot(SessionSnapshotContent {
                total_messages,
                distinct_tools: normalize_distinct_tools_for_summary(&distinct_tools),
                transcript: clean_transcript_lines(&transcript),
                messages,
                progress: turn_diagnostics.map(|turn_diagnostics| SessionProgress {
                    turn_diagnostics: Some(turn_diagnostics),
                    ..SessionProgress::default()
                }),
            })
        })?;

        let path = self.write_snapshot(prepared)?;
        if let Some(parent) = path.parent() {
            apply_session_retention_best_effort(parent);
        }
        Ok(path)
    }

    /// Persist a progress snapshot synchronously, without applying the async throttle.
    pub fn persist_progress(&self, args: SessionProgressArgs) -> Result<PathBuf> {
        let mut perf = PerfSpan::new("diapason.perf.session_progress_write_ms");
        perf.tag("mode", "sync");

        let prepared = self.prepare_snapshot_with_revision(|| self.build_progress_snapshot(args))?;

        self.write_snapshot(prepared)
    }

    /// Persist progress asynchronously and report whether this call wrote a
    /// new durable snapshot.
    ///
    /// A throttled checkpoint still returns the archive path for diagnostics,
    /// but it must not be treated as durable by callers that acknowledge
    /// state only after history has been written.
    pub async fn persist_progress_async_with_status(
        &self,
        args: SessionProgressArgs,
    ) -> Result<SessionProgressPersistenceStatus> {
        self.persist_progress_async_with_status_inner(args, false).await
    }

    async fn persist_progress_async_with_status_inner(
        &self,
        args: SessionProgressArgs,
        bypass_throttle: bool,
    ) -> Result<SessionProgressPersistenceStatus> {
        let mut perf = PerfSpan::new("diapason.perf.session_progress_write_ms");
        perf.tag("mode", if bypass_throttle { "async_forced" } else { "async" });

        if !history_persistence_enabled() {
            return Ok(SessionProgressPersistenceStatus::Disabled(self.path.clone()));
        }
        if !bypass_throttle && !self.should_persist_progress(args.turn_number)? {
            return Ok(SessionProgressPersistenceStatus::Throttled(self.path.clone()));
        }

        let prepared = self.prepare_snapshot_with_revision(|| self.build_progress_snapshot(args))?;
        let path = self.write_snapshot_async(prepared).await?;
        Ok(SessionProgressPersistenceStatus::Persisted(path))
    }

    /// Persist progress immediately, bypassing the normal progress throttle.
    ///
    /// This is intended for terminal handoff checkpoints where the latest
    /// conversation must be durable before an external artefact is written.
    pub async fn persist_progress_async_with_status_forced(
        &self,
        args: SessionProgressArgs,
    ) -> Result<SessionProgressPersistenceStatus> {
        self.persist_progress_async_with_status_inner(args, true).await
    }

    /// Persist a durable checkpoint without applying the progress throttle.
    ///
    /// Callers use this at state boundaries where losing the most recent
    /// message would make a resumed session inconsistent. History persistence
    /// and payload-size policy still apply.
    pub async fn persist_checkpoint_async(
        &self,
        args: SessionProgressArgs,
    ) -> Result<SessionProgressPersistenceStatus> {
        self.persist_progress_async_with_status_forced(args).await
    }

    /// Prepares the checkpoint snapshot without writing it.
    ///
    /// A caller that must gate on the payload before it replaces the archive
    /// on disk inspects the prepared snapshot and then writes it with
    /// [`Self::write_prepared_checkpoint_async`]. That keeps a rejected
    /// snapshot from overwriting the evidence an earlier checkpoint made
    /// durable. Returns `None` when history persistence is disabled.
    pub fn prepare_checkpoint_snapshot(&self, args: SessionProgressArgs) -> Result<Option<PreparedCheckpoint>> {
        self.prepare_checkpoint_snapshot_at(self.capture_revision()?, args)
    }

    /// Capture the revision before reading the history that will form a checkpoint.
    pub fn capture_revision(&self) -> Result<ArchiveRevision> {
        let snapshot = self
            .revision
            .lock()
            .map_err(|error| anyhow::anyhow!("session revision lock poisoned: {error}"))?
            .clone();
        Ok(ArchiveRevision { archive_path: self.path.clone(), snapshot })
    }

    /// Prepare history captured with `revision`; a later commit cannot make
    /// older caller-owned messages appear current during snapshot preparation.
    pub fn prepare_checkpoint_snapshot_at(
        &self,
        revision: ArchiveRevision,
        args: SessionProgressArgs,
    ) -> Result<Option<PreparedCheckpoint>> {
        anyhow::ensure!(revision.archive_path == self.path, "revision belongs to a different archive");
        Ok(prepare_snapshot_for_write(self.build_progress_snapshot(args))?.map(|snapshot| PreparedCheckpoint {
            archive_path: self.path.clone(),
            snapshot,
            expected_revision: revision.snapshot,
        }))
    }

    /// Writes a snapshot prepared by [`Self::prepare_checkpoint_snapshot`].
    ///
    /// The snapshot is already compacted, so this writes exactly the payload
    /// the caller inspected.
    pub async fn write_prepared_checkpoint_async(&self, prepared: PreparedCheckpoint) -> Result<PathBuf> {
        let archive = self.clone();
        tokio::task::spawn_blocking(move || archive.commit_snapshot_if_revision(prepared))
            .await
            .context("session checkpoint writer stopped")?
    }

    /// Persist progress asynchronously and return the archive path.
    ///
    /// Use [`Self::persist_progress_async_with_status`] when the caller needs
    /// to distinguish a durable write from a throttled or disabled attempt.
    pub async fn persist_progress_async(&self, args: SessionProgressArgs) -> Result<PathBuf> {
        Ok(self.persist_progress_async_with_status(args).await?.path().to_path_buf())
    }

    fn write_snapshot(&self, prepared: Option<PreparedCheckpoint>) -> Result<PathBuf> {
        let Some(prepared) = prepared else {
            return Ok(self.path.clone());
        };

        self.commit_snapshot_if_revision(prepared)
    }

    async fn write_snapshot_async(&self, prepared: Option<PreparedCheckpoint>) -> Result<PathBuf> {
        let Some(prepared) = prepared else {
            return Ok(self.path.clone());
        };

        self.write_prepared_checkpoint_async(prepared).await
    }

    /// Capture the observed revision before constructing or compacting the payload.
    /// A clone committing during either operation makes this checkpoint stale.
    fn prepare_snapshot_with_revision(
        &self,
        build: impl FnOnce() -> SessionSnapshot,
    ) -> Result<Option<PreparedCheckpoint>> {
        let expected_revision = self
            .revision
            .lock()
            .map_err(|error| anyhow::anyhow!("session revision lock poisoned: {error}"))?
            .clone();
        Ok(prepare_snapshot_for_write(build())?.map(|snapshot| PreparedCheckpoint {
            archive_path: self.path.clone(),
            snapshot,
            expected_revision,
        }))
    }

    /// Compare-and-commit under an archive-specific lock shared by independent handles.
    /// A stale handle cannot replace a newer snapshot, including a staged tool call.
    #[cfg(test)]
    fn commit_snapshot(&self, snapshot: SessionSnapshot) -> Result<PathBuf> {
        self.write_snapshot(self.prepare_snapshot_with_revision(|| snapshot)?)
    }

    fn commit_snapshot_if_revision(&self, prepared: PreparedCheckpoint) -> Result<PathBuf> {
        let PreparedCheckpoint { archive_path, snapshot, expected_revision } = prepared;
        anyhow::ensure!(archive_path == self.path, "checkpoint belongs to a different archive");
        let mut expected = self
            .revision
            .lock()
            .map_err(|error| anyhow::anyhow!("session revision lock poisoned: {error}"))?;
        anyhow::ensure!(*expected == expected_revision, "stale session revision");
        let lock_path = self.path.with_extension("json.lock");
        let lock_file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)
            .context("failed to open session revision lock")?;
        lock_file.lock_exclusive().context("failed to lock session revision")?;
        let current = match std::fs::read(&self.path) {
            Ok(bytes) => Some(
                serde_json::from_slice::<SessionSnapshot>(&bytes)
                    .context("failed to decode current session revision")?,
            ),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error).context("failed to read current session revision"),
        };
        anyhow::ensure!(current == expected_revision, "stale session revision");
        if let Some(previous) = current.as_ref() {
            anyhow::ensure!(
                previous.metadata.workspace_path == snapshot.metadata.workspace_path,
                "session workspace ownership changed"
            );
        }
        write_private_json_file_sync(&self.path, &snapshot)?;
        *expected = Some(snapshot);
        Ok(self.path.clone())
    }

    fn should_persist_progress(&self, turn_number: usize) -> Result<bool> {
        let min_interval = Duration::from_millis(defaults::DEFAULT_SESSION_PROGRESS_MIN_INTERVAL_MS);
        let min_turns = defaults::DEFAULT_SESSION_PROGRESS_MIN_TURN_DELTA;

        let mut throttle = self
            .progress_throttle
            .lock()
            .map_err(|err| anyhow::anyhow!("session progress throttle lock poisoned: {err}"))
            .context("Failed to evaluate session progress persistence throttle")?;
        if turn_number <= throttle.last_turn {
            return Ok(false);
        }
        if throttle.last_written.elapsed() < min_interval && turn_number.saturating_sub(throttle.last_turn) < min_turns
        {
            return Ok(false);
        }

        throttle.last_written = Instant::now();
        throttle.last_turn = turn_number;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::{write_private_json_file_async, write_private_json_file_sync};
    use serde::{Serialize, Serializer};

    struct FailingArchiveSerialization;

    impl Serialize for FailingArchiveSerialization {
        fn serialize<S: Serializer>(&self, _serializer: S) -> Result<S::Ok, S::Error> {
            Err(serde::ser::Error::custom("archive serialization sentinel failure"))
        }
    }

    #[tokio::test]
    async fn archive_write_failures_hide_paths_and_preserve_io_sources() {
        let directory = tempfile::tempdir().expect("temporary archive root");
        let blocked_parent = directory.path().join("private-archive-path-sentinel");
        std::fs::write(&blocked_parent, b"not a directory").expect("block archive parent");
        let path = blocked_parent.join("session.json");

        for asynchronous in [false, true] {
            let result = if asynchronous {
                write_private_json_file_async(&path, &"snapshot").await
            } else {
                write_private_json_file_sync(&path, &"snapshot")
            };
            let error = result.expect_err("writing through a file must fail");
            let surfaced = error.to_string();
            assert_eq!(surfaced, "failed to write private session archive");
            assert!(!surfaced.contains("private-archive-path-sentinel"));
            assert!(!surfaced.contains(&path.display().to_string()));
            assert!(error.downcast_ref::<std::io::Error>().is_some(), "I/O error source remains inspectable");
        }
    }

    #[tokio::test]
    async fn archive_serialization_failures_hide_paths_and_preserve_serializer_sources() {
        let path = std::path::Path::new("/private-archive-path-sentinel/session.json");
        for asynchronous in [false, true] {
            let result = if asynchronous {
                write_private_json_file_async(path, &FailingArchiveSerialization).await
            } else {
                write_private_json_file_sync(path, &FailingArchiveSerialization)
            };
            let error = result.expect_err("failing serializer must fail before filesystem access");
            let surfaced = error.to_string();
            assert!(surfaced.contains("private session archive"));
            assert!(!surfaced.contains("private-archive-path-sentinel"));
            assert_eq!(error.root_cause().to_string(), "archive serialization sentinel failure");
            assert!(error.downcast_ref::<serde_json::Error>().is_some());
        }
    }
}

#[cfg(test)]
mod revision_tests {
    use super::*;
    use crate::utils::session_archive::{SessionArchiveMetadata, SessionListing, SessionProgressArgs};
    use chrono::Utc;

    fn snapshot(workspace: &Path) -> SessionSnapshot {
        SessionSnapshot {
            metadata: SessionArchiveMetadata::new(
                "workspace",
                workspace.to_string_lossy(),
                "model",
                "provider",
                "theme",
                "low",
            ),
            started_at: Utc::now(),
            ended_at: Utc::now(),
            total_messages: 0,
            distinct_tools: Vec::new(),
            transcript: Vec::new(),
            messages: Vec::new(),
            progress: None,
            error_logs: Vec::new(),
        }
    }

    fn progress_args(total_messages: usize) -> SessionProgressArgs {
        SessionProgressArgs {
            total_messages,
            distinct_tools: Vec::new(),
            messages: Vec::new(),
            recent_messages: Vec::new(),
            turn_number: 1,
            token_usage: None,
            max_context_tokens: None,
            loaded_skills: None,
            turn_diagnostics: None,
        }
    }

    #[tokio::test]
    async fn stale_prepared_checkpoint_from_clone_cannot_replace_newer_history() {
        let dir = tempfile::tempdir().expect("archive root");
        let path = dir.path().join("session-issue-47.json");
        let initial = snapshot(dir.path());
        write_private_json_file_sync(&path, &initial).expect("seed existing archive");
        let listing = SessionListing { path: path.clone(), snapshot: initial.clone() };
        let archive = SessionArchive::resume_from_listing(&listing, initial.metadata.clone());
        let other_path = dir.path().join("other-session.json");
        write_private_json_file_sync(&other_path, &initial).expect("seed identical independent archive");
        let other_listing = SessionListing {
            path: other_path.clone(),
            snapshot: initial.clone(),
        };
        let other = SessionArchive::resume_from_listing(&other_listing, initial.metadata.clone());
        let misplaced = archive
            .prepare_checkpoint_snapshot(progress_args(2))
            .expect("prepare")
            .expect("enabled");
        let error = other
            .write_prepared_checkpoint_async(misplaced)
            .await
            .expect_err("different archive");
        assert!(error.to_string().contains("different archive"));
        assert_eq!(std::fs::read(&other_path).expect("independent"), std::fs::read(&path).expect("original"));
        let stale_clone = archive.clone();
        let stale = stale_clone
            .prepare_checkpoint_snapshot(progress_args(2))
            .expect("prepare stale checkpoint")
            .expect("history enabled");
        let newer = archive
            .prepare_checkpoint_snapshot(progress_args(3))
            .expect("prepare newer checkpoint")
            .expect("history enabled");
        archive
            .write_prepared_checkpoint_async(newer)
            .await
            .expect("commit newer checkpoint");
        let persisted_newer = std::fs::read(&path).expect("read newer checkpoint");

        let error = stale_clone
            .write_prepared_checkpoint_async(stale)
            .await
            .expect_err("old prepared checkpoint must fail");
        assert!(error.to_string().contains("stale session revision"));
        assert_eq!(std::fs::read(&path).expect("read surviving checkpoint"), persisted_newer);
        let surviving: SessionSnapshot = serde_json::from_slice(&persisted_newer).expect("decode surviving checkpoint");
        assert_eq!(surviving.total_messages, 3);
    }

    #[tokio::test]
    async fn source_revision_captured_before_payload_rejects_a_later_stale_preparation() {
        let dir = tempfile::tempdir().expect("archive root");
        let path = dir.path().join("source-revision-race.json");
        let initial = snapshot(dir.path());
        write_private_json_file_sync(&path, &initial).expect("seed archive");
        let listing = SessionListing { path: path.clone(), snapshot: initial.clone() };
        let archive = SessionArchive::resume_from_listing(&listing, initial.metadata.clone());
        let writer = archive.clone();

        let source_revision = archive.capture_revision().expect("capture with old source history");
        let old_messages = progress_args(2);
        writer
            .persist_progress(progress_args(3))
            .expect("commit newer history before preparation");
        let surviving = std::fs::read(&path).expect("newer bytes");
        let stale = archive
            .prepare_checkpoint_snapshot_at(source_revision, old_messages)
            .expect("prepare old payload")
            .expect("enabled");
        let error = archive
            .write_prepared_checkpoint_async(stale)
            .await
            .expect_err("old source history cannot bind to newer revision");
        assert!(error.to_string().contains("stale session revision"));
        assert_eq!(std::fs::read(&path).expect("read surviving archive"), surviving);
    }

    #[test]
    fn progress_payload_cannot_bind_to_revision_committed_during_build() {
        let dir = tempfile::tempdir().expect("archive root");
        let path = dir.path().join("session-progress-race.json");
        let initial = snapshot(dir.path());
        write_private_json_file_sync(&path, &initial).expect("seed archive");
        let listing = SessionListing { path: path.clone(), snapshot: initial.clone() };
        let archive = SessionArchive::resume_from_listing(&listing, initial.metadata.clone());
        let newer = archive.clone();

        let stale = archive
            .prepare_snapshot_with_revision(|| {
                newer.persist_progress(progress_args(3)).expect("commit newer progress");
                archive.build_progress_snapshot(progress_args(2))
            })
            .expect("prepare stale progress")
            .expect("history enabled");
        let committed = std::fs::read(&path).expect("read newer progress");
        let error = archive
            .write_snapshot(Some(stale))
            .expect_err("stale progress cannot replace newer history");
        assert!(error.to_string().contains("stale session revision"));
        assert_eq!(std::fs::read(&path).expect("read surviving progress"), committed);
    }

    #[tokio::test]
    async fn final_payload_cannot_bind_to_revision_committed_during_build() {
        let dir = tempfile::tempdir().expect("archive root");
        let path = dir.path().join("session-final-race.json");
        let initial = snapshot(dir.path());
        write_private_json_file_sync(&path, &initial).expect("seed archive");
        let listing = SessionListing { path: path.clone(), snapshot: initial.clone() };
        let archive = SessionArchive::resume_from_listing(&listing, initial.metadata.clone());
        let newer = archive.clone();

        let stale = archive
            .prepare_snapshot_with_revision(|| {
                newer.persist_progress(progress_args(3)).expect("commit newer progress");
                archive.build_snapshot(SessionSnapshotContent {
                    total_messages: 2,
                    distinct_tools: Vec::new(),
                    transcript: Vec::new(),
                    messages: Vec::new(),
                    progress: None,
                })
            })
            .expect("prepare stale final snapshot")
            .expect("history enabled");
        let committed = std::fs::read(&path).expect("read newer progress");
        let error = archive
            .write_snapshot_async(Some(stale))
            .await
            .expect_err("stale final snapshot cannot replace newer history");
        assert!(error.to_string().contains("stale session revision"));
        assert_eq!(std::fs::read(&path).expect("read surviving history"), committed);
    }

    #[test]
    fn stale_archive_handle_cannot_overwrite_newer_history() {
        let dir = tempfile::tempdir().expect("archive root");
        let path = dir.path().join("session-issue-47.json");
        let initial = snapshot(dir.path());
        write_private_json_file_sync(&path, &initial).expect("seed existing archive");
        let listing = SessionListing { path: path.clone(), snapshot: initial.clone() };
        let first = SessionArchive::resume_from_listing(&listing, initial.metadata.clone());
        let stale = SessionArchive::resume_from_listing(&listing, initial.metadata.clone());
        let mut newer = initial.clone();
        newer.total_messages = 1;
        first.commit_snapshot(newer.clone()).expect("first revision wins");
        let mut older = initial.clone();
        older.total_messages = 2;
        assert!(stale.commit_snapshot(older).is_err(), "stale revision must fail");
        let persisted: SessionSnapshot =
            serde_json::from_slice(&std::fs::read(&path).expect("read archive")).expect("decode archive");
        assert_eq!(persisted, newer);
    }

    #[test]
    fn archive_commit_rejects_workspace_takeover() {
        let dir = tempfile::tempdir().expect("archive root");
        let path = dir.path().join("session-issue-47.json");
        let initial = snapshot(dir.path());
        write_private_json_file_sync(&path, &initial).expect("seed existing archive");
        let listing = SessionListing { path: path.clone(), snapshot: initial.clone() };
        let owner = SessionArchive::resume_from_listing(&listing, initial.metadata.clone());
        let changed = snapshot(&dir.path().join("other"));
        assert!(owner.commit_snapshot(changed).is_err(), "workspace owner cannot change on resume");
        assert_eq!(std::fs::read(&path).expect("archive remains"), serde_json::to_vec_pretty(&initial).unwrap());
    }
}
