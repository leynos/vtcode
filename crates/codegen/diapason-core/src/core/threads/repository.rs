//! Archive discovery and identifier reservation for application thread consumers.
//!
//! The file adapter preserves current archive formats and directory rules.
//! Durable snapshot commits retain the existing archive format and revision gate.

use crate::utils::session_archive::{
    PreparedCheckpoint, SessionArchive, SessionArchiveMetadata, SessionListing, SessionSnapshot,
    find_session_by_identifier, list_recent_sessions, reserve_session_archive_identifier,
};
use anyhow::Result;
use async_trait::async_trait;
use std::path::{Path, PathBuf};

/// Repository operations used to start, resume, and list application threads.
#[async_trait]
pub trait SessionRepository: Send + Sync {
    /// Reserve a filename-safe identifier for a new thread archive.
    async fn reserve_identifier(&self, workspace_label: &str, custom_suffix: Option<String>) -> Result<String>;
    /// Open a fresh archive for the reserved identifier.
    async fn create(&self, metadata: SessionArchiveMetadata, identifier: String) -> Result<SessionArchive>;
    /// Restore the revision and metadata of an existing archive.
    fn resume(&self, listing: &SessionListing, metadata: SessionArchiveMetadata) -> SessionArchive {
        SessionArchive::resume_from_listing(listing, metadata)
    }
    /// Load an archive by its exact identifier.
    async fn find(&self, identifier: &str) -> Result<Option<SessionListing>>;
    /// List recent archives, newest first; zero requests all entries.
    async fn list_recent(&self, limit: usize) -> Result<Vec<SessionListing>>;
    /// Commit an archive snapshot only if its loaded revision is still current.
    async fn commit(&self, archive: &SessionArchive, checkpoint: PreparedCheckpoint) -> Result<PathBuf>;
    /// Read the exact snapshot location returned by `commit` for verification.
    async fn read_committed(&self, path: &Path) -> Result<SessionSnapshot>;
}

/// Adapter over the existing archive directory and format.
pub struct FileSessionRepository;

#[async_trait]
impl SessionRepository for FileSessionRepository {
    async fn create(&self, metadata: SessionArchiveMetadata, identifier: String) -> Result<SessionArchive> {
        SessionArchive::new_with_identifier(metadata, identifier).await
    }

    async fn reserve_identifier(&self, workspace_label: &str, custom_suffix: Option<String>) -> Result<String> {
        reserve_session_archive_identifier(workspace_label, custom_suffix).await
    }

    async fn find(&self, identifier: &str) -> Result<Option<SessionListing>> {
        find_session_by_identifier(identifier).await
    }

    async fn list_recent(&self, limit: usize) -> Result<Vec<SessionListing>> {
        list_recent_sessions(limit).await
    }

    async fn commit(&self, archive: &SessionArchive, checkpoint: PreparedCheckpoint) -> Result<PathBuf> {
        archive.write_prepared_checkpoint_async(checkpoint).await
    }

    async fn read_committed(&self, path: &Path) -> Result<SessionSnapshot> {
        diapason_commons::fs::read_private_json_file(path).await
    }
}

#[cfg(test)]
pub(super) mod test_support;
#[cfg(test)]
mod tests;
