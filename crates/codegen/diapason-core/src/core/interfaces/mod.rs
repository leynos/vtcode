//! Shared interface definitions bridging the CLI binary and reusable
//! diapason-core abstractions.
//!
//! The traits exposed here let the binary depend on narrow contracts for
//! driving sessions and servicing ACP
//! transports without directly depending on concrete implementations.

pub mod acp;
pub mod session;

pub use acp::{AcpClientAdapter, AcpLaunchParams};
pub use session::{SessionRuntime, SessionRuntimeParams};
