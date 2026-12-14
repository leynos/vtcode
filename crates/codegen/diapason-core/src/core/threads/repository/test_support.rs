//! In-memory archive adapter for thread and repository tests.
use super::*;
use crate::utils::session_archive::generate_session_archive_identifier;
use chrono::Utc;
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};

/// Ephemeral adapter for application tests that use no process-global directory.
pub(in crate::core::threads) struct MemorySessionRepository {
    state: Mutex<MemoryRepositoryState>,
}

impl MemorySessionRepository {
    pub(in crate::core::threads) fn with_listings(listings: impl IntoIterator<Item = SessionListing>) -> Self {
        let listings = listings.into_iter().map(|listing| (listing.path.clone(), listing)).collect();
        Self {
            state: Mutex::new(MemoryRepositoryState { listings, ..MemoryRepositoryState::default() }),
        }
    }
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
