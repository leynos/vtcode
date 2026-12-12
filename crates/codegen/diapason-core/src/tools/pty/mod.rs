//! PTY session management for headless tools.

mod command_utils;
mod formatting;
mod manager;
mod manager_utils;
mod preview;
mod screen_backend;
mod scrollback;
mod session;
mod types;

pub use command_utils::{is_cargo_command, is_cargo_command_string, is_development_toolchain_command};
pub use manager::PtyManager;
pub use portable_pty::PtySize;
pub use preview::PtyPreviewRenderer;
pub use types::{PtyCommandRequest, PtyCommandResult, PtyOutputCallback};

/// A PTY backend holds no live handle for the requested session.
///
/// The exec-session manager releases the PTY backend's handle before it removes
/// its dispatch record: closing a session releases the backend first and the
/// record second, so a concurrent read can find the record and still miss the
/// handle. That race is an expected exit, not an observed failure, and callers
/// need to tell it apart from a backend fault without parsing message text.
#[derive(Debug, thiserror::Error)]
#[error("PTY session '{session_id}' not found")]
pub(crate) struct PtySessionNotFound {
    pub(crate) session_id: String,
}

/// Bounded-memory metadata for a PTY session's complete output spool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PtyOutputStats {
    pub total_bytes: u64,
    pub truncated: bool,
    pub spool_path: String,
    pub spool_available: bool,
    pub spool_complete: bool,
}
