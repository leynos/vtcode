//! The hang limit shared by the tests that run the binary.

/// How long a test waits before it decides that the code under test hangs.
///
/// Only for guards against a hang. A test about timing keeps its own limit.
/// The value is far above what a loaded machine needs, so that reaching it
/// means a real hang.
pub const TEST_HANG_LIMIT: std::time::Duration = std::time::Duration::from_secs(60);
