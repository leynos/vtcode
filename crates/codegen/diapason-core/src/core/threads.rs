//! Thread message history, turn admission, and archive lifecycle.
//!
//! History edits that must observe and replace messages as one step go
//! through [`ThreadRuntimeHandle::mutate_messages`], so another owner cannot
//! interleave a read or write inside the update.
use crate::exec::events::ThreadEvent;
use crate::llm::provider::Message;
use crate::utils::session_archive::{
    SessionArchive, SessionArchiveMetadata, SessionForkMode, SessionListing, session_listing_matches_workspace,
};
use crate::utils::session_debug::runtime_archive_session_id;
use anyhow::{Result, anyhow};
use diapason_macros::StringNewtype;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;

mod repository;
pub use repository::{FileSessionRepository, SessionRepository};
use uuid::Uuid;

const DEFAULT_EVENT_BUFFER_CAPACITY: usize = 512;

/// Unique identifier for a thread in the runtime.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, StringNewtype)]
pub struct ThreadId(String);

/// Unique identifier for a submission within a thread turn.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, StringNewtype)]
pub struct SubmissionId(String);

impl SubmissionId {
    /// Generate a new submission identifier with a `sub-` prefix.
    pub fn generate() -> Self {
        Self(format!("sub-{}", Uuid::new_v4()))
    }
}

impl Default for SubmissionId {
    fn default() -> Self {
        Self::generate()
    }
}

#[derive(Debug, Clone)]
pub struct ThreadEventRecord {
    pub sequence: u64,
    pub thread_id: ThreadId,
    pub submission_id: Option<SubmissionId>,
    pub turn_id: Option<String>,
    pub event: ThreadEvent,
}

#[derive(Debug, Clone)]
pub struct ThreadSnapshot {
    pub thread_id: ThreadId,
    pub metadata: Option<SessionArchiveMetadata>,
    pub archive_listing: Option<SessionListing>,
    pub messages: Vec<Message>,
    pub loaded_skills: Vec<String>,
    pub turn_in_flight: bool,
}

#[derive(Debug, Clone)]
pub struct ThreadBootstrap {
    pub metadata: Option<SessionArchiveMetadata>,
    pub archive_listing: Option<SessionListing>,
    pub messages: Vec<Message>,
    pub loaded_skills: Vec<String>,
}

impl ThreadBootstrap {
    pub fn new(metadata: Option<SessionArchiveMetadata>) -> Self {
        Self {
            metadata,
            archive_listing: None,
            messages: Vec::new(),
            loaded_skills: Vec::new(),
        }
    }

    pub fn from_listing(listing: SessionListing) -> Self {
        Self {
            metadata: Some(listing.snapshot.metadata.clone()),
            messages: messages_from_session_listing(&listing),
            loaded_skills: loaded_skills_from_session_listing(&listing),
            archive_listing: Some(listing),
        }
    }

    pub fn from_snapshot(snapshot: ThreadSnapshot) -> Self {
        Self {
            metadata: snapshot.metadata,
            archive_listing: snapshot.archive_listing,
            messages: snapshot.messages,
            loaded_skills: snapshot.loaded_skills,
        }
    }

    pub fn with_messages(mut self, messages: Vec<Message>) -> Self {
        self.messages = messages;
        self
    }

    pub fn with_loaded_skills(mut self, loaded_skills: Vec<String>) -> Self {
        self.loaded_skills = loaded_skills;
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionQueryScope {
    CurrentWorkspace(PathBuf),
    All,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArchivedSessionIntent {
    ResumeInPlace,
    ForkNewArchive {
        custom_suffix: Option<String>,
        summarize: bool,
    },
}

#[derive(Debug, Clone)]
pub struct PreparedArchivedSession {
    pub source: SessionListing,
    pub workspace: PathBuf,
    pub bootstrap: ThreadBootstrap,
    pub thread_id: String,
    pub archive: SessionArchive,
}

#[derive(Default)]
struct ThreadEventStore {
    capacity: usize,
    next_sequence: u64,
    events: VecDeque<ThreadEventRecord>,
}

impl ThreadEventStore {
    fn with_capacity(capacity: usize) -> Self {
        Self { capacity: capacity.max(1), ..Self::default() }
    }

    fn push(
        &mut self,
        thread_id: &ThreadId,
        submission_id: Option<SubmissionId>,
        turn_id: Option<String>,
        event: ThreadEvent,
    ) {
        let record = ThreadEventRecord {
            sequence: self.next_sequence,
            thread_id: thread_id.clone(),
            submission_id,
            turn_id,
            event,
        };
        self.next_sequence = self.next_sequence.saturating_add(1);

        if self.events.len() >= self.capacity {
            self.events.pop_front();
        }
        self.events.push_back(record);
    }

    fn snapshot(&self) -> Vec<ThreadEventRecord> {
        self.events.iter().cloned().collect()
    }
}

struct ThreadSessionState {
    thread_id: ThreadId,
    metadata: Option<SessionArchiveMetadata>,
    archive_listing: Option<SessionListing>,
    messages: Vec<Message>,
    loaded_skills: Vec<String>,
    turn_in_flight: bool,
}

impl ThreadSessionState {
    fn snapshot(&self) -> ThreadSnapshot {
        ThreadSnapshot {
            thread_id: self.thread_id.clone(),
            metadata: self.metadata.clone(),
            archive_listing: self.archive_listing.clone(),
            messages: self.messages.clone(),
            loaded_skills: self.loaded_skills.clone(),
            turn_in_flight: self.turn_in_flight,
        }
    }
}

#[derive(Clone)]
pub struct ThreadRuntimeHandle {
    inner: Arc<ThreadRuntimeInner>,
}

struct ThreadRuntimeInner {
    session: Mutex<ThreadSessionState>,
    event_store: Mutex<ThreadEventStore>,
}

impl ThreadRuntimeHandle {
    fn new(thread_id: ThreadId, bootstrap: ThreadBootstrap, event_capacity: usize) -> Self {
        let session = ThreadSessionState {
            thread_id,
            metadata: bootstrap.metadata,
            archive_listing: bootstrap.archive_listing,
            messages: bootstrap.messages,
            loaded_skills: bootstrap.loaded_skills,
            turn_in_flight: false,
        };

        Self {
            inner: Arc::new(ThreadRuntimeInner {
                session: Mutex::new(session),
                event_store: Mutex::new(ThreadEventStore::with_capacity(event_capacity)),
            }),
        }
    }

    pub fn thread_id(&self) -> ThreadId {
        self.inner.session.lock().thread_id.clone()
    }

    pub fn snapshot(&self) -> ThreadSnapshot {
        self.inner.session.lock().snapshot()
    }

    pub fn metadata(&self) -> Option<SessionArchiveMetadata> {
        self.inner.session.lock().metadata.clone()
    }

    pub fn replace_metadata(&self, metadata: Option<SessionArchiveMetadata>) {
        self.inner.session.lock().metadata = metadata;
    }

    /// Returns the archive listing this thread was resumed from, if any.
    ///
    /// ACP uses it to detect that a persisted session was attached from
    /// storage and therefore may need tool-result repair.
    pub fn archive_listing(&self) -> Option<SessionListing> {
        self.inner.session.lock().archive_listing.clone()
    }

    /// Return a point-in-time copy of the thread's message history.
    pub fn messages(&self) -> Vec<Message> {
        self.inner.session.lock().messages.clone()
    }

    /// Applies a short, synchronous mutation while holding the session lock.
    ///
    /// The callback must not call methods on this handle, perform I/O, or
    /// await.  Keeping the callback non-reentrant and bounded ensures that
    /// callers can update the message history atomically without introducing
    /// another owner for session state.
    pub fn mutate_messages<T>(&self, mutation: impl FnOnce(&mut Vec<Message>) -> T) -> T {
        let mut session = self.inner.session.lock();
        mutation(&mut session.messages)
    }

    /// Replace the whole message history in one locked write.
    ///
    /// Prefer [`Self::mutate_messages`] when the new history depends on the
    /// current one.
    pub fn replace_messages(&self, messages: Vec<Message>) {
        self.inner.session.lock().messages = messages;
    }

    /// Append one message to the thread history.
    pub fn append_message(&self, message: Message) {
        self.inner.session.lock().messages.push(message);
    }

    pub fn begin_turn(&self) -> Result<SubmissionId> {
        let mut session = self.inner.session.lock();
        if session.turn_in_flight {
            return Err(anyhow!("thread '{}' already has an in-flight turn", session.thread_id));
        }

        session.turn_in_flight = true;
        Ok(SubmissionId::generate())
    }

    pub fn finish_turn(&self) {
        self.inner.session.lock().turn_in_flight = false;
    }

    pub fn record_event(&self, submission_id: Option<SubmissionId>, turn_id: Option<String>, event: ThreadEvent) {
        let thread_id = self.thread_id();
        self.inner.event_store.lock().push(&thread_id, submission_id, turn_id, event);
    }

    pub fn replay_recent(&self) -> Vec<ThreadEventRecord> {
        self.inner.event_store.lock().snapshot()
    }

    pub fn recent_events(&self) -> Vec<ThreadEvent> {
        self.replay_recent().into_iter().map(|record| record.event).collect()
    }
}

#[derive(Clone)]
pub struct ThreadManager {
    event_buffer_capacity: usize,
    repository: Arc<dyn SessionRepository>,
}

impl Default for ThreadManager {
    fn default() -> Self {
        Self::new()
    }
}

impl ThreadManager {
    pub fn new() -> Self {
        Self::with_repository(Arc::new(FileSessionRepository))
    }

    /// Use an explicit repository for thread identifier reservation and lookup.
    ///
    /// The default constructor retains the existing file-backed archive behaviour.
    pub fn with_repository(repository: Arc<dyn SessionRepository>) -> Self {
        Self {
            event_buffer_capacity: DEFAULT_EVENT_BUFFER_CAPACITY,
            repository,
        }
    }

    pub fn with_event_buffer_capacity(event_buffer_capacity: usize) -> Self {
        Self {
            event_buffer_capacity: event_buffer_capacity.max(1),
            ..Self::new()
        }
    }

    pub fn start_thread_with_identifier(
        &self,
        identifier: impl Into<String>,
        bootstrap: ThreadBootstrap,
    ) -> ThreadRuntimeHandle {
        ThreadRuntimeHandle::new(ThreadId::new(identifier.into()), bootstrap, self.event_buffer_capacity)
    }

    pub async fn start_thread(
        &self,
        workspace_label: &str,
        custom_suffix: Option<String>,
        bootstrap: ThreadBootstrap,
    ) -> Result<ThreadRuntimeHandle> {
        let identifier = self.repository.reserve_identifier(workspace_label, custom_suffix).await?;
        Ok(self.start_thread_with_identifier(identifier, bootstrap))
    }

    pub async fn resume_thread(&self, identifier: &str) -> Result<Option<ThreadRuntimeHandle>> {
        let listing = self.repository.find(identifier).await?;
        Ok(listing.map(|listing| {
            self.start_thread_with_identifier(listing.identifier(), ThreadBootstrap::from_listing(listing))
        }))
    }

    /// List sessions through the repository configured for this manager.
    pub async fn list_recent_sessions_in_scope(
        &self,
        limit: usize,
        scope: &SessionQueryScope,
    ) -> Result<Vec<SessionListing>> {
        list_recent_sessions_in_scope_with_repository(self.repository.as_ref(), limit, scope).await
    }
}

pub async fn list_recent_sessions_in_scope(limit: usize, scope: &SessionQueryScope) -> Result<Vec<SessionListing>> {
    list_recent_sessions_in_scope_with_repository(&FileSessionRepository, limit, scope).await
}

/// Apply the existing workspace and active-session filters to repository listings.
pub async fn list_recent_sessions_in_scope_with_repository(
    repository: &dyn SessionRepository,
    limit: usize,
    scope: &SessionQueryScope,
) -> Result<Vec<SessionListing>> {
    let mut listings = repository.list_recent(limit.saturating_mul(4).max(limit)).await?;
    if let SessionQueryScope::CurrentWorkspace(workspace) = scope {
        listings.retain(|listing| session_listing_matches_workspace(listing, workspace));
    }
    let current_id = runtime_archive_session_id();
    listings.retain(|listing| {
        if listing.snapshot.total_messages == 0 {
            return false;
        }
        if let Some(ref current) = current_id
            && listing.identifier() == *current
        {
            return false;
        }
        true
    });
    listings.truncate(limit);
    Ok(listings)
}

pub async fn prepare_archived_session(
    source: SessionListing,
    workspace: PathBuf,
    metadata: SessionArchiveMetadata,
    intent: ArchivedSessionIntent,
    reserved_identifier: Option<String>,
) -> Result<PreparedArchivedSession> {
    prepare_archived_session_with_repository(
        &FileSessionRepository,
        source,
        workspace,
        metadata,
        intent,
        reserved_identifier,
    )
    .await
}

/// Resume or fork a listing through the same repository that discovered it.
pub async fn prepare_archived_session_with_repository(
    repository: &dyn SessionRepository,
    source: SessionListing,
    workspace: PathBuf,
    metadata: SessionArchiveMetadata,
    intent: ArchivedSessionIntent,
    reserved_identifier: Option<String>,
) -> Result<PreparedArchivedSession> {
    anyhow::ensure!(
        session_listing_matches_workspace(&source, &workspace)
            && !metadata.workspace_path.trim().is_empty()
            && session_listing_matches_workspace(&source, Path::new(&metadata.workspace_path)),
        "archived session belongs to a different workspace"
    );
    // Keep the stored owner spelling stable across equivalent cwd forms.
    let mut metadata = metadata;
    metadata.workspace_path.clone_from(&source.snapshot.metadata.workspace_path);
    let mut metadata = preserve_prompt_cache_lineage_if_compatible(metadata, &source.snapshot.metadata);
    metadata.continuation_metadata = source.snapshot.metadata.continuation_metadata.clone();
    // Preserve the source session's primary agent ("mode") so a resume/fork keeps
    // running the same agent instead of falling back to the config default.
    if metadata.primary_agent.is_none() {
        metadata.primary_agent = source.snapshot.metadata.primary_agent.clone();
    }
    let mut bootstrap = ThreadBootstrap::from_listing(source.clone());
    bootstrap.metadata = Some(metadata.clone());

    let thread_id = match &intent {
        ArchivedSessionIntent::ResumeInPlace => source.identifier(),
        ArchivedSessionIntent::ForkNewArchive { custom_suffix, .. } => {
            if let Some(identifier) = reserved_identifier {
                identifier
            } else {
                repository
                    .reserve_identifier(&metadata.workspace_label, custom_suffix.clone())
                    .await?
            }
        }
    };

    if let ArchivedSessionIntent::ForkNewArchive { summarize, .. } = &intent {
        metadata.parent_session_id = Some(source.identifier());
        metadata.fork_mode = Some(if *summarize {
            SessionForkMode::Summarized
        } else {
            SessionForkMode::FullCopy
        });
        bootstrap.metadata = Some(metadata.clone());
    }

    let archive = match intent {
        ArchivedSessionIntent::ResumeInPlace => repository.resume(&source, metadata),
        ArchivedSessionIntent::ForkNewArchive { .. } => repository.create(metadata, thread_id.clone()).await?,
    };

    Ok(PreparedArchivedSession { source, workspace, bootstrap, thread_id, archive })
}

fn preserve_prompt_cache_lineage_if_compatible(
    mut metadata: SessionArchiveMetadata,
    source: &SessionArchiveMetadata,
) -> SessionArchiveMetadata {
    let is_compatible = metadata.workspace_path == source.workspace_path
        && metadata.provider == source.provider
        && metadata.model == source.model;
    if is_compatible && let Some(lineage_id) = source.prompt_cache_lineage_id.as_ref() {
        metadata.prompt_cache_lineage_id = Some(lineage_id.clone());
    }
    metadata
}

pub fn messages_from_session_listing(listing: &SessionListing) -> Vec<Message> {
    if !listing.snapshot.messages.is_empty() {
        listing.snapshot.messages.iter().map(Message::from).collect()
    } else if let Some(progress) = &listing.snapshot.progress
        && !progress.recent_messages.is_empty()
    {
        progress.recent_messages.iter().map(Message::from).collect()
    } else {
        Vec::new()
    }
}

pub fn loaded_skills_from_session_listing(listing: &SessionListing) -> Vec<String> {
    listing
        .snapshot
        .progress
        .as_ref()
        .map(|progress| progress.loaded_skills.clone())
        .filter(|skills| !skills.is_empty())
        .unwrap_or_else(|| listing.snapshot.metadata.loaded_skills.clone())
}

pub fn build_thread_archive_metadata(
    workspace: &Path,
    model: &str,
    provider: &str,
    theme: &str,
    reasoning_effort: &str,
) -> SessionArchiveMetadata {
    let workspace_label = workspace.file_name().and_then(|value| value.to_str()).unwrap_or("workspace");

    SessionArchiveMetadata::new(
        workspace_label,
        workspace.to_string_lossy().to_string(),
        model,
        provider,
        theme,
        reasoning_effort,
    )
    .ensure_prompt_cache_lineage_id()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::events::{ThreadEvent, ThreadStartedEvent};
    use crate::llm::provider::MessageRole;
    use crate::utils::session_archive::{
        SessionArchiveMetadata, SessionMessage, SessionProgress, SessionSnapshot,
        clear_sessions_dir_override_for_tests, override_sessions_dir_for_tests,
    };
    use chrono::Utc;
    use std::sync::{LazyLock, Mutex};
    use tempfile::TempDir;

    static SESSION_DIR_TEST_GUARD: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

    #[test]
    fn event_store_evicts_old_records() {
        let manager = ThreadManager::with_event_buffer_capacity(2);
        let handle = manager.start_thread_with_identifier("thread-1", ThreadBootstrap::new(None));

        handle.record_event(
            None,
            None,
            ThreadEvent::ThreadStarted(ThreadStartedEvent { thread_id: "thread-1".to_string() }),
        );
        handle.record_event(
            None,
            Some("turn-1".to_string()),
            ThreadEvent::ThreadStarted(ThreadStartedEvent { thread_id: "thread-1-turn-1".to_string() }),
        );
        handle.record_event(
            None,
            Some("turn-2".to_string()),
            ThreadEvent::ThreadStarted(ThreadStartedEvent { thread_id: "thread-1-turn-2".to_string() }),
        );

        let records = handle.replay_recent();
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].sequence, 1);
        assert_eq!(records[1].sequence, 2);
    }

    #[test]
    fn start_thread_with_identifier_preserves_message_history() {
        let manager = ThreadManager::new();
        let bootstrap = ThreadBootstrap::new(None)
            .with_messages(vec![Message::user("hello".to_string())])
            .with_loaded_skills(vec!["repo-skill".to_string()]);
        let handle = manager.start_thread_with_identifier("thread-123", bootstrap);

        assert_eq!(handle.thread_id().as_str(), "thread-123");
        let snapshot = handle.snapshot();
        assert_eq!(snapshot.messages.len(), 1);
        assert_eq!(snapshot.loaded_skills, vec!["repo-skill".to_string()]);
    }

    #[test]
    fn submit_enforces_single_in_flight_turn() {
        let manager = ThreadManager::new();
        let handle = manager.start_thread_with_identifier("thread-123", ThreadBootstrap::new(None));

        let _first = handle.begin_turn().expect("first turn");
        let err = handle.begin_turn().expect_err("second turn should fail");
        assert!(err.to_string().contains("in-flight turn"));
        handle.finish_turn();
        handle.begin_turn().expect("turn after finish");
    }

    /// Keeps a concurrent append that starts while a message mutation holds the
    /// lock.
    #[test]
    fn mutate_messages_keeps_an_append_started_during_the_mutation() {
        use std::sync::{Arc, Barrier, mpsc};
        use std::time::Duration;

        let manager = ThreadManager::new();
        let handle = manager.start_thread_with_identifier(
            "thread-atomic-messages",
            ThreadBootstrap::new(None).with_messages(vec![Message::user("before".to_string())]),
        );
        let mutation_started = Arc::new(Barrier::new(2));
        let release_mutation = Arc::new(Barrier::new(2));
        let (append_started_tx, append_started_rx) = mpsc::channel();
        let (append_finished_tx, append_finished_rx) = mpsc::channel();

        std::thread::scope(|scope| {
            let mutation_handle = handle.clone();
            let mutation_started_for_worker = Arc::clone(&mutation_started);
            let release_mutation_for_worker = Arc::clone(&release_mutation);
            let mutation = scope.spawn(move || {
                mutation_handle.mutate_messages(|messages| {
                    // Read before the barrier and write after it, so a
                    // concurrent append that interleaves would be overwritten
                    // by this assignment. Only a lock held for the whole
                    // closure keeps the append.
                    let mut staged = messages.clone();
                    staged.push(Message::assistant("staged".to_string()));
                    mutation_started_for_worker.wait();
                    release_mutation_for_worker.wait();
                    *messages = staged;
                });
            });

            mutation_started.wait();
            let append_handle = handle.clone();
            let append = scope.spawn(move || {
                append_started_tx.send(()).expect("append start observer");
                append_handle.append_message(Message::user("concurrent".to_string()));
                append_finished_tx.send(()).expect("append completion observer");
            });

            append_started_rx
                .recv()
                .expect("append worker starts after mutation lock acquisition");
            assert!(
                append_finished_rx.recv_timeout(Duration::from_millis(100)).is_err(),
                "an append begun while the mutation holds the lock must not finish before release"
            );
            release_mutation.wait();
            mutation.join().expect("message mutation thread");
            append_finished_rx.recv().expect("append finishes after mutation release");
            append.join().expect("message append thread");
        });

        let contents = handle
            .messages()
            .into_iter()
            .map(|message| message.content.as_text().to_string())
            .collect::<Vec<_>>();
        assert_eq!(contents, ["before", "staged", "concurrent"]);
    }

    #[test]
    #[serial_test::serial(session_dir_override)]
    fn list_recent_sessions_in_scope_filters_by_workspace() {
        let _guard = SESSION_DIR_TEST_GUARD.lock().expect("session dir test guard");
        let tmp = TempDir::new().expect("temp dir");
        override_sessions_dir_for_tests(tmp.path());

        let listing = SessionListing {
            path: tmp.path().join("session-alpha.json"),
            snapshot: SessionSnapshot {
                metadata: SessionArchiveMetadata::new(
                    "ws",
                    tmp.path().join("workspace").display().to_string(),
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
        };
        std::fs::write(&listing.path, serde_json::to_string(&listing.snapshot).expect("serialize snapshot"))
            .expect("write listing");

        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        let filtered = runtime
            .block_on(list_recent_sessions_in_scope(
                5,
                &SessionQueryScope::CurrentWorkspace(tmp.path().join("workspace")),
            ))
            .expect("filter by workspace");
        let all = runtime
            .block_on(list_recent_sessions_in_scope(5, &SessionQueryScope::All))
            .expect("list all");

        clear_sessions_dir_override_for_tests();

        assert_eq!(filtered.len(), 1);
        assert_eq!(all.len(), 1);
    }

    #[test]
    #[serial_test::serial(session_dir_override)]
    fn prepare_archived_session_resume_reuses_source_identifier_and_archive() {
        let _guard = SESSION_DIR_TEST_GUARD.lock().expect("session dir test guard");
        let tmp = TempDir::new().expect("temp dir");
        override_sessions_dir_for_tests(tmp.path());

        let listing = SessionListing {
            path: tmp.path().join("session-source.json"),
            snapshot: SessionSnapshot {
                metadata: SessionArchiveMetadata::new(
                    "ws",
                    tmp.path().join("workspace").display().to_string(),
                    "old-model",
                    "old-provider",
                    "old-theme",
                    "medium",
                )
                .with_primary_agent("plan"),
                started_at: Utc::now(),
                ended_at: Utc::now(),
                total_messages: 2,
                distinct_tools: vec!["tool_a".to_string()],
                transcript: Vec::new(),
                messages: vec![SessionMessage::new(MessageRole::User, "hello")],
                progress: Some(Box::new(SessionProgress {
                    turn_number: 1,
                    recent_messages: vec![SessionMessage::new(MessageRole::Assistant, "recent")],
                    tool_summaries: Vec::new(),
                    token_usage: None,
                    max_context_tokens: None,
                    loaded_skills: vec!["skill_a".to_string()],
                    turn_diagnostics: None,
                })),
                error_logs: Vec::new(),
            },
        };

        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        let prepared = runtime
            .block_on(prepare_archived_session(
                listing.clone(),
                tmp.path().join("workspace"),
                SessionArchiveMetadata::new(
                    "ws",
                    tmp.path().join(".").join("workspace").display().to_string(),
                    "new-model",
                    "new-provider",
                    "new-theme",
                    "high",
                ),
                ArchivedSessionIntent::ResumeInPlace,
                Some("should-not-be-used".to_string()),
            ))
            .expect("prepare resume");

        assert_eq!(
            prepared.bootstrap.metadata.as_ref().expect("metadata").workspace_path,
            listing.snapshot.metadata.workspace_path
        );
        let foreign_workspace = tmp.path().join("foreign-workspace");
        let rejected = runtime.block_on(prepare_archived_session(
            listing.clone(),
            foreign_workspace.clone(),
            SessionArchiveMetadata::new(
                "ws",
                foreign_workspace.display().to_string(),
                "new-model",
                "new-provider",
                "new-theme",
                "high",
            ),
            ArchivedSessionIntent::ForkNewArchive { custom_suffix: None, summarize: false },
            Some("session-foreign".to_string()),
        ));
        assert!(rejected.is_err(), "a fork cannot change session workspace ownership");

        clear_sessions_dir_override_for_tests();

        assert_eq!(prepared.thread_id, listing.identifier());
        assert_eq!(prepared.archive.path(), listing.path.as_path());
        assert_eq!(prepared.bootstrap.messages[0].content.as_text(), "hello");
        assert_eq!(prepared.bootstrap.loaded_skills, vec!["skill_a".to_string()]);
        assert_eq!(prepared.bootstrap.metadata.as_ref().expect("metadata").model, "new-model");
        // Resume preserves the source session's primary agent ("mode").
        assert_eq!(prepared.bootstrap.metadata.as_ref().expect("metadata").primary_agent.as_deref(), Some("plan"));
    }

    #[test]
    #[serial_test::serial(session_dir_override)]
    fn prepare_archived_session_fork_uses_new_identifier_and_preserves_history() {
        let _guard = SESSION_DIR_TEST_GUARD.lock().expect("session dir test guard");
        let tmp = TempDir::new().expect("temp dir");
        override_sessions_dir_for_tests(tmp.path());

        let listing = SessionListing {
            path: tmp.path().join("session-source.json"),
            snapshot: SessionSnapshot {
                metadata: SessionArchiveMetadata::new(
                    "ws",
                    tmp.path().join("workspace").display().to_string(),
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
        };

        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        let prepared = runtime
            .block_on(prepare_archived_session(
                listing.clone(),
                tmp.path().join("workspace"),
                SessionArchiveMetadata::new(
                    "ws",
                    tmp.path().join("workspace").display().to_string(),
                    "model",
                    "provider",
                    "theme",
                    "medium",
                ),
                ArchivedSessionIntent::ForkNewArchive {
                    custom_suffix: Some("branch".to_string()),
                    summarize: false,
                },
                Some("session-forked".to_string()),
            ))
            .expect("prepare fork");

        clear_sessions_dir_override_for_tests();

        assert_eq!(prepared.thread_id, "session-forked");
        assert_ne!(prepared.archive.path(), listing.path.as_path());
        assert!(prepared.archive.path().ends_with(Path::new("session-forked.json")));
        assert_eq!(prepared.bootstrap.messages[0].content.as_text(), "hello");
        assert_eq!(
            prepared
                .bootstrap
                .metadata
                .as_ref()
                .and_then(|metadata| metadata.parent_session_id.as_deref()),
            Some("session-source")
        );
        assert_eq!(
            prepared.bootstrap.metadata.as_ref().and_then(|metadata| metadata.fork_mode),
            Some(SessionForkMode::FullCopy)
        );
    }

    #[test]
    #[serial_test::serial(session_dir_override)]
    fn prepare_archived_session_preserves_prompt_cache_lineage_when_compatible() {
        let _guard = SESSION_DIR_TEST_GUARD.lock().expect("session dir test guard");
        let tmp = TempDir::new().expect("temp dir");
        override_sessions_dir_for_tests(tmp.path());

        let listing = SessionListing {
            path: tmp.path().join("session-source.json"),
            snapshot: SessionSnapshot {
                metadata: SessionArchiveMetadata::new(
                    "ws",
                    tmp.path().join("workspace").display().to_string(),
                    "model",
                    "provider",
                    "theme",
                    "medium",
                )
                .with_prompt_cache_lineage_id("lineage-source"),
                started_at: Utc::now(),
                ended_at: Utc::now(),
                total_messages: 1,
                distinct_tools: Vec::new(),
                transcript: Vec::new(),
                messages: vec![SessionMessage::new(MessageRole::User, "hello")],
                progress: None,
                error_logs: Vec::new(),
            },
        };

        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        let prepared = runtime
            .block_on(prepare_archived_session(
                listing,
                tmp.path().join("workspace"),
                SessionArchiveMetadata::new(
                    "ws",
                    tmp.path().join("workspace").display().to_string(),
                    "model",
                    "provider",
                    "theme",
                    "medium",
                )
                .with_prompt_cache_lineage_id("lineage-new"),
                ArchivedSessionIntent::ResumeInPlace,
                None,
            ))
            .expect("prepare resume");

        clear_sessions_dir_override_for_tests();

        assert_eq!(
            prepared
                .bootstrap
                .metadata
                .as_ref()
                .and_then(|metadata| metadata.prompt_cache_lineage_id.as_deref()),
            Some("lineage-source")
        );
    }

    #[test]
    #[serial_test::serial(session_dir_override)]
    fn prepare_archived_session_resets_prompt_cache_lineage_on_model_change() {
        let _guard = SESSION_DIR_TEST_GUARD.lock().expect("session dir test guard");
        let tmp = TempDir::new().expect("temp dir");
        override_sessions_dir_for_tests(tmp.path());

        let listing = SessionListing {
            path: tmp.path().join("session-source.json"),
            snapshot: SessionSnapshot {
                metadata: SessionArchiveMetadata::new(
                    "ws",
                    tmp.path().join("workspace").display().to_string(),
                    "model-a",
                    "provider",
                    "theme",
                    "medium",
                )
                .with_prompt_cache_lineage_id("lineage-source"),
                started_at: Utc::now(),
                ended_at: Utc::now(),
                total_messages: 1,
                distinct_tools: Vec::new(),
                transcript: Vec::new(),
                messages: vec![SessionMessage::new(MessageRole::User, "hello")],
                progress: None,
                error_logs: Vec::new(),
            },
        };

        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        let prepared = runtime
            .block_on(prepare_archived_session(
                listing,
                tmp.path().join("workspace"),
                SessionArchiveMetadata::new(
                    "ws",
                    tmp.path().join("workspace").display().to_string(),
                    "model-b",
                    "provider",
                    "theme",
                    "medium",
                )
                .with_prompt_cache_lineage_id("lineage-new"),
                ArchivedSessionIntent::ResumeInPlace,
                None,
            ))
            .expect("prepare resume");

        clear_sessions_dir_override_for_tests();

        assert_eq!(
            prepared
                .bootstrap
                .metadata
                .as_ref()
                .and_then(|metadata| metadata.prompt_cache_lineage_id.as_deref()),
            Some("lineage-new")
        );
    }

    #[test]
    fn messages_from_session_listing_preserves_assistant_phases_from_progress() {
        let listing = SessionListing {
            path: PathBuf::from("session.json"),
            snapshot: SessionSnapshot {
                metadata: SessionArchiveMetadata::new("ws", "/tmp/ws", "gpt-5.6-sol", "openai", "theme", "medium"),
                started_at: Utc::now(),
                ended_at: Utc::now(),
                total_messages: 2,
                distinct_tools: Vec::new(),
                transcript: Vec::new(),
                messages: Vec::new(),
                progress: Some(Box::new(SessionProgress {
                    turn_number: 2,
                    recent_messages: vec![
                        SessionMessage::from(
                            &Message::assistant("Working".to_string())
                                .with_phase(Some(crate::llm::provider::AssistantPhase::Commentary)),
                        ),
                        SessionMessage::from(
                            &Message::assistant("Done".to_string())
                                .with_phase(Some(crate::llm::provider::AssistantPhase::FinalAnswer)),
                        ),
                    ],
                    tool_summaries: Vec::new(),
                    token_usage: None,
                    max_context_tokens: None,
                    loaded_skills: Vec::new(),
                    turn_diagnostics: None,
                })),
                error_logs: Vec::new(),
            },
        };

        let messages = messages_from_session_listing(&listing);
        assert_eq!(
            messages.iter().map(|message| message.phase).collect::<Vec<_>>(),
            vec![
                Some(crate::llm::provider::AssistantPhase::Commentary),
                Some(crate::llm::provider::AssistantPhase::FinalAnswer),
            ]
        );
    }
}
