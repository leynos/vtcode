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
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Ephemeral adapter: application tests need no process-global directory.
#[derive(Default)]
struct MemorySessionRepository {
    listing: Mutex<Option<SessionListing>>,
    committed_revision: Mutex<Option<SessionSnapshot>>,
}

#[async_trait]
impl SessionRepository for MemorySessionRepository {
    async fn create(&self, metadata: SessionArchiveMetadata, identifier: String) -> Result<SessionArchive> {
        let path = PathBuf::from("/memory").join(format!("{identifier}.json"));
        Ok(SessionArchive::from_path(path, metadata, Utc::now()))
    }

    async fn reserve_identifier(&self, workspace_label: &str, suffix: Option<String>) -> Result<String> {
        Ok(generate_session_archive_identifier(workspace_label, suffix))
    }

    async fn find(&self, identifier: &str) -> Result<Option<SessionListing>> {
        Ok(self
            .listing
            .lock()
            .as_ref()
            .filter(|listing| listing.identifier() == identifier)
            .cloned())
    }

    async fn list_recent(&self, limit: usize) -> Result<Vec<SessionListing>> {
        Ok(self
            .listing
            .lock()
            .iter()
            .take(if limit == 0 { usize::MAX } else { limit })
            .cloned()
            .collect())
    }

    async fn commit(&self, archive: &SessionArchive, checkpoint: PreparedCheckpoint) -> Result<PathBuf> {
        let mut listing = self.listing.lock();
        let mut revision = self.committed_revision.lock();
        anyhow::ensure!(revision.as_ref() == checkpoint.expected_revision(), "stale session revision");
        let current = listing.as_mut().ok_or_else(|| anyhow::anyhow!("missing memory session"))?;
        let snapshot = checkpoint.into_snapshot();
        anyhow::ensure!(
            current.snapshot.metadata.workspace_path == snapshot.metadata.workspace_path,
            "session workspace ownership changed"
        );
        *revision = Some(snapshot.clone());
        archive.record_memory_revision(snapshot.clone());
        current.snapshot = snapshot;
        Ok(current.path.clone())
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
    for count in [2, 3] {
        let committed = archive
            .prepare_checkpoint_snapshot(SessionProgressArgs {
                total_messages: count,
                distinct_tools: Vec::new(),
                messages: known.snapshot.messages.clone(),
                recent_messages: known.snapshot.messages.clone(),
                turn_number: count - 1,
                token_usage: None,
                max_context_tokens: None,
                loaded_skills: None,
                turn_diagnostics: None,
            })
            .expect("prepare archive checkpoint")
            .expect("history persistence enabled");
        repository.commit(&archive, committed).await.expect("commit archive revision");
        let reloaded = repository
            .find(&identifier)
            .await
            .expect("reload committed archive")
            .expect("archive remains");
        assert_eq!(reloaded.snapshot.total_messages, count);
    }
}

#[tokio::test]
async fn memory_repository_contract_needs_no_session_dir_override() {
    let workspace = PathBuf::from("/workspace/issue-47");
    let known = fixture(PathBuf::from("/memory/session-known.json"), &workspace);
    let memory = Arc::new(MemorySessionRepository::default());
    *memory.listing.lock() = Some(known.clone());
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
    assert_repository_contract(memory, &known, &workspace).await;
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
