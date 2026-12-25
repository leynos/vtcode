//! # Utility Functions and Helpers
//!
//! This module provides various utility functions and helpers used throughout Diapason,
//! including configuration management, safety utilities, and common operations.
//!
//! ## Modules Overview
//!
//! ### Configuration Management (`dot_config`)
//! - **User Preferences**: Theme settings, UI preferences, cache configuration
//! - **Provider Configuration**: LLM provider settings and API keys
//! - **Dotfile Management**: `.diapason` directory and configuration files
//!
//! ### Safety Utilities (`safety`)
//! - **Path Validation**: Workspace boundary checking
//! - **Command Sanitization**: Safe command execution
//! - **Input Validation**: User input sanitization
//!
//! ### ANSI and Colours (`ansi_parser`, `colours`)
//! - **Terminal Colours**: ANSI colour codes and styling
//! - **Colour Management**: Theme support and colour schemes
//! - **Cross-platform**: Works on different terminal types
//!
//! ### Git Integration (`diapasongitignore`)
//! - **Gitignore Management**: Automatic `.diapasongitignore` creation
//! - **Pattern Matching**: File exclusion patterns
//! - **Workspace Safety**: Prevents accidental file operations
//!
//! ### Path Utilities (`path`)
//! - **Path Normalization**: Resolve `.` and `..` components
//! - **Shared Utilities**: Common path operations
//!
//! ## Basic Usage Examples
//!
//! ### Configuration Management
//! ```rust,ignore
//! use diapason_core::utils::dot_config::DotManager;
//!
//! #[tokio::main]
//! async fn main() -> Result<(), Box<dyn std::error::Error>> {
//!     // Create the store once, at the entry point, and pass it to consumers
//!     let store = DotManager::new()?;
//!
//!     // Change a preference under the configuration lock
//!     store.update_theme_preference("dark").await?;
//!
//!     let config = store.load_config().await?;
//!     println!("Theme: {}", config.preferences.theme);
//!
//!     Ok(())
//! }
//! ```
//!
//! ### Path Safety
//! ```rust,ignore
//! use diapason_core::utils::safety::validate_workspace_path;
//! use std::path::PathBuf;
//!
//! let workspace = PathBuf::from("/home/user/project");
//! let file_path = PathBuf::from("src/main.rs");
//!
//! // Validate path is within workspace
//! match validate_workspace_path(&workspace, &file_path) {
//!     Ok(valid_path) => println!("Safe path: {}", valid_path.display()),
//!     Err(e) => eprintln!("Unsafe path: {}", e),
//! }
//! ```
//!
//! ### Git Integration
//! ```rust,ignore
//! use diapason_core::utils::diapasongitignore::initialize_diapason_gitignore;
//!
//! #[tokio::main]
//! async fn main() -> Result<(), Box<dyn std::error::Error>> {
//!     let workspace = std::env::current_dir()?;
//!
//!     // Initialize .diapasongitignore
//!     initialize_diapason_gitignore(&workspace).await?;
//!
//!     println!("Git integration initialized");
//!     Ok(())
//! }
//! ```

pub mod ansi_capabilities;
pub mod ansi_codes;
pub mod ansi_parser;
pub mod async_line_writer;
pub mod async_utils;
pub mod at_pattern;
pub mod cached_style_parser;
pub mod colours;
pub mod common;
pub mod diapasongitignore;
pub mod diff;
pub mod diff_styles;
pub mod dot_config;
pub mod error_log_collector;
pub mod error_messages;
pub mod file_input;
pub mod file_utils;
pub mod file_workflow;
pub mod formatting;
pub mod gatekeeper;
pub mod http_client;
pub mod image_processing;
pub mod migration;
pub mod path;
pub mod safety;
pub mod search;
pub mod serde_helpers;
pub mod session_archive;
pub mod session_debug;
pub mod session_transcript_norm;
pub mod style_helpers;
pub mod tokens;
pub mod tool_name_parsing;
pub mod trace_writer;
pub mod tty;
pub mod unicode_monitor;
pub mod validation;

pub use cached_style_parser::CachedStyleParser;
pub use common::{ProjectOverview, build_project_overview, current_timestamp, merge_env_patterns};
pub use style_helpers::*;
