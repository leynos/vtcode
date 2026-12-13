//! Shared discovery contract for memory and existing archive files.
use super::*;
use crate::core::threads::{SessionQueryScope, ThreadBootstrap, ThreadManager};
use crate::llm::provider::MessageRole;
use crate::utils::session_archive::{
    PreparedCheckpoint, SessionArchiveMetadata, SessionMessage, SessionProgressArgs, SessionSnapshot,
    clear_sessions_dir_override_for_tests, generate_session_archive_identifier, override_sessions_dir_for_tests,
};
use anyhow::Result;
use chrono::Utc;
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Ephemeral adapter: application tests need no process-global directory.
#[derive(Default)]
struct MemorySessionRepository {
    state: Mutex<MemoryRepositoryState>,
}

#[derive(Default)]
struct MemoryRepositoryState {
    reserved: HashSet<PathBuf>,
    listings: HashMap<PathBuf, SessionListing>,
}

#[async_trait]
impl SessionRepository for MemorySessionRepository {
    async fn create(&self, metadata: SessionArchiveMetadata, identifier: String) -> Result<SessionArchive> {
        let path = PathBuf::from("/memory").join(format!("{identifier}.json"));
        let mut state = self.state.lock();
        anyhow::ensure!(
            !state.reserved.contains(&path) && !state.listings.contains_key(&path),
            "session identifier already exists"
        );
        state.reserved.insert(path.clone());
        Ok(SessionArchive::from_path(path, metadata, Utc::now()))
    }

    fn resume(&self, listing: &SessionListing, metadata: SessionArchiveMetadata) -> SessionArchive {
        SessionArchive::resume_from_repository_listing(listing, metadata)
    }

    async fn reserve_identifier(&self, workspace_label: &str, suffix: Option<String>) -> Result<String> {
        Ok(generate_session_archive_identifier(workspace_label, suffix))
    }

    async fn find(&self, identifier: &str) -> Result<Option<SessionListing>> {
        Ok(self
            .state
            .lock()
            .listings
            .values()
            .find(|listing| listing.identifier() == identifier)
            .cloned())
    }

    async fn list_recent(&self, limit: usize) -> Result<Vec<SessionListing>> {
        let mut listings = self.state.lock().listings.values().cloned().collect::<Vec<_>>();
        listings.sort_by(|left, right| right.snapshot.started_at.cmp(&left.snapshot.started_at));
        listings.truncate(if limit == 0 { usize::MAX } else { limit });
        Ok(listings)
    }

    async fn commit(&self, archive: &SessionArchive, checkpoint: PreparedCheckpoint) -> Result<PathBuf> {
        let path = archive.path().to_path_buf();
        anyhow::ensure!(checkpoint.archive_path() == path.as_path(), "checkpoint belongs to a different archive");
        let mut state = self.state.lock();
        let current = state.listings.get(&path).map(|listing| &listing.snapshot);
        anyhow::ensure!(current == checkpoint.expected_revision(), "stale session revision");
        anyhow::ensure!(current.is_some() || state.reserved.contains(&path), "missing memory session");
        let expected = checkpoint.expected_revision().cloned();
        let snapshot = checkpoint.into_snapshot();
        if let Some(previous) = current {
            anyhow::ensure!(
                previous.metadata.workspace_path == snapshot.metadata.workspace_path,
                "session workspace ownership changed"
            );
        }
        archive.record_repository_revision(expected.as_ref(), snapshot.clone())?;
        state
            .listings
            .insert(path.clone(), SessionListing { path: path.clone(), snapshot });
        state.reserved.remove(&path);
        Ok(path)
    }

    async fn read_committed(&self, path: &Path) -> Result<SessionSnapshot> {
        Ok(self
            .state
            .lock()
            .listings
            .get(path)
            .ok_or_else(|| anyhow::anyhow!("missing memory checkpoint"))?
            .snapshot
            .clone())
    }
}

fn fixture(path: PathBuf, workspace: &Path) -> SessionListing {
    SessionListing {
        path,
        snapshot: SessionSnapshot {
            metadata: SessionArchiveMetadata::new(
                "workspace",
                workspace.display().to_string(),
                "model",
                "provider",
                "theme",
                "medium",
            ),
            started_at: Utc::now(),
            ended_at: Utc::now(),
            total_messages: 1,
            distinct_tools: Vec::new(),
            transcript: Vec::new(),
            messages: vec![SessionMessage::new(MessageRole::User, "hello")],
            progress: None,
            error_logs: Vec::new(),
        },
    }
}

fn progress_args_for_contract(total_messages: usize, messages: &[SessionMessage]) -> SessionProgressArgs {
    SessionProgressArgs {
        total_messages,
        distinct_tools: Vec::new(),
        messages: messages.to_vec(),
        recent_messages: messages.to_vec(),
        turn_number: total_messages.saturating_sub(1),
        token_usage: None,
        max_context_tokens: None,
        loaded_skills: None,
        turn_diagnostics: None,
    }
}

async fn assert_repository_contract(repository: Arc<dyn SessionRepository>, known: &SessionListing, workspace: &Path) {
    let manager = ThreadManager::with_repository(Arc::clone(&repository));
    let identifier = known.identifier();
    let found = repository
        .find(&identifier)
        .await
        .expect("lookup succeeds")
        .expect("archive exists");
    assert_eq!(found.snapshot.metadata.workspace_path, workspace.display().to_string());
    assert!(repository.find("missing-session").await.expect("missing lookup").is_none());
    assert!(repository.find("../escape").await.expect("invalid lookup").is_none());

    let reserved = manager
        .start_thread("workspace", None, ThreadBootstrap::new(None))
        .await
        .expect("reserve thread");
    assert_ne!(reserved.thread_id().as_str(), identifier);
    assert!(
        reserved
            .thread_id()
            .as_str()
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
    );

    let resumed = manager
        .resume_thread(&identifier)
        .await
        .expect("resume lookup")
        .expect("resumed thread");
    assert_eq!(resumed.thread_id().as_str(), identifier);
    assert_eq!(resumed.messages()[0].content.as_text(), "hello");
    assert_eq!(repository.list_recent(0).await.expect("list all").len(), 1);
    let scoped = manager
        .list_recent_sessions_in_scope(5, &SessionQueryScope::CurrentWorkspace(workspace.to_path_buf()))
        .await
        .expect("list workspace");
    assert_eq!(scoped.len(), 1);
    let unrelated = manager
        .list_recent_sessions_in_scope(5, &SessionQueryScope::CurrentWorkspace(workspace.join("other")))
        .await
        .expect("list unrelated workspace");
    assert!(unrelated.is_empty());

    let archive = repository.resume(known, known.snapshot.metadata.clone());
    let stale = repository.resume(known, known.snapshot.metadata.clone());
    for count in [2, 3] {
        let committed = archive
            .prepare_checkpoint_snapshot_at(
                archive.capture_revision().expect("source revision"),
                SessionProgressArgs {
                    total_messages: count,
                    distinct_tools: Vec::new(),
                    messages: known.snapshot.messages.clone(),
                    recent_messages: known.snapshot.messages.clone(),
                    turn_number: count - 1,
                    token_usage: None,
                    max_context_tokens: None,
                    loaded_skills: None,
                    turn_diagnostics: None,
                },
            )
            .expect("prepare archive checkpoint")
            .expect("history persistence enabled");
        repository.commit(&archive, committed).await.expect("commit archive revision");
        let reloaded = repository
            .find(&identifier)
            .await
            .expect("reload committed archive")
            .expect("archive remains");
        assert_eq!(reloaded.snapshot.total_messages, count);
        assert_eq!(
            repository
                .read_committed(&reloaded.path)
                .await
                .expect("read exact commit")
                .total_messages,
            count
        );
    }
    let stale_checkpoint = stale
        .prepare_checkpoint_snapshot_at(
            stale.capture_revision().expect("source revision"),
            progress_args_for_contract(4, &known.snapshot.messages),
        )
        .expect("prepare stale handle")
        .expect("enabled");
    assert!(repository.commit(&stale, stale_checkpoint).await.is_err(), "stale handle must fail");

    let new_id = repository.reserve_identifier("workspace", None).await.expect("new identifier");
    let new_archive = repository
        .create(known.snapshot.metadata.clone(), new_id.clone())
        .await
        .expect("create new archive");
    assert!(repository.find(&new_id).await.expect("uncommitted lookup").is_none());
    let first = new_archive
        .prepare_checkpoint_snapshot_at(
            new_archive.capture_revision().expect("source revision"),
            progress_args_for_contract(1, &known.snapshot.messages),
        )
        .expect("prepare first commit")
        .expect("enabled");
    let new_path = repository.commit(&new_archive, first).await.expect("first commit");
    let loaded = repository
        .find(&new_id)
        .await
        .expect("reload new archive")
        .expect("new listing");
    assert_eq!(loaded.path, new_path);
    assert_eq!(repository.read_committed(&new_path).await.expect("read new archive"), loaded.snapshot);
    let resumed = repository.resume(&loaded, loaded.snapshot.metadata.clone());
    let next = resumed
        .prepare_checkpoint_snapshot_at(
            resumed.capture_revision().expect("source revision"),
            progress_args_for_contract(2, &loaded.snapshot.messages),
        )
        .expect("prepare resumed commit")
        .expect("enabled");
    repository.commit(&resumed, next).await.expect("resumed commit");

    let other_workspace = workspace.join("other");
    let other_id = repository.reserve_identifier("other", None).await.expect("other identifier");
    let mut other_metadata = known.snapshot.metadata.clone();
    other_metadata.workspace_path = other_workspace.display().to_string();
    let other_archive = repository
        .create(other_metadata, other_id.clone())
        .await
        .expect("other archive");
    let other_checkpoint = other_archive
        .prepare_checkpoint_snapshot_at(
            other_archive.capture_revision().expect("source revision"),
            progress_args_for_contract(1, &known.snapshot.messages),
        )
        .expect("prepare other workspace")
        .expect("enabled");
    repository
        .commit(&other_archive, other_checkpoint)
        .await
        .expect("other workspace commit");
    assert!(repository.find(&other_id).await.expect("other lookup").is_some());
    let scoped = manager
        .list_recent_sessions_in_scope(5, &SessionQueryScope::CurrentWorkspace(other_workspace))
        .await
        .expect("other workspace listing");
    assert_eq!(scoped.len(), 1);
    assert_eq!(scoped[0].identifier(), other_id);
}

#[tokio::test]
async fn memory_repository_contract_needs_no_session_dir_override() {
    let workspace = PathBuf::from("/workspace/issue-47");
    let known = fixture(PathBuf::from("/memory/session-known.json"), &workspace);
    let memory = Arc::new(MemorySessionRepository::default());
    memory.state.lock().listings.insert(known.path.clone(), known.clone());
    let fork = crate::core::threads::prepare_archived_session_with_repository(
        memory.as_ref(),
        known.clone(),
        workspace.clone(),
        known.snapshot.metadata.clone(),
        crate::core::threads::ArchivedSessionIntent::ForkNewArchive { custom_suffix: None, summarize: false },
        None,
    )
    .await
    .expect("fork with no global session directory");
    assert_eq!(fork.archive.path(), Path::new("/memory").join(format!("{}.json", fork.thread_id)));
    assert_ne!(fork.thread_id, known.identifier());
    assert_repository_contract(memory.clone(), &known, &workspace).await;
    let fork_checkpoint = fork
        .archive
        .prepare_checkpoint_snapshot_at(
            fork.archive.capture_revision().expect("source revision"),
            progress_args_for_contract(1, &known.snapshot.messages),
        )
        .expect("prepare fork")
        .expect("enabled");
    memory.commit(&fork.archive, fork_checkpoint).await.expect("first fork commit");
    let fork_listing = memory.find(&fork.thread_id).await.expect("reload fork").expect("fork listing");
    assert_eq!(fork_listing.path.as_path(), fork.archive.path());
    assert_eq!(memory.read_committed(&fork_listing.path).await.expect("read fork"), fork_listing.snapshot);
}

struct SessionDirOverrideGuard;
impl Drop for SessionDirOverrideGuard {
    fn drop(&mut self) {
        clear_sessions_dir_override_for_tests();
    }
}

#[serial_test::serial(session_dir_override)]
#[tokio::test]
async fn file_repository_contract_loads_existing_archive_format() {
    let directory = tempfile::tempdir().expect("archive directory");
    override_sessions_dir_for_tests(directory.path());
    let _override_guard = SessionDirOverrideGuard;
    let workspace = directory.path().join("workspace");
    let known = fixture(directory.path().join("session-known.json"), &workspace);
    std::fs::write(&known.path, serde_json::to_vec(&known.snapshot).expect("serialize archive"))
        .expect("write archive");
    assert_repository_contract(Arc::new(FileSessionRepository), &known, &workspace).await;
}
