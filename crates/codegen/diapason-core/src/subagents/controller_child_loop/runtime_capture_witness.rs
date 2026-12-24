//! Counts each controller tree's runtime captures for tests that must observe
//! the capture rather than a status change that precedes it.
//!
//! Keyed by the tree's shared state allocation, pruned when a tree is dropped,
//! so every clone of one controller observes the same count and a test cannot
//! read another test's progress.

use super::*;
use std::sync::{Mutex, OnceLock, Weak};

struct CaptureCount {
    state: Weak<RwLock<ControllerState>>,
    captures: u64,
}

fn captures() -> &'static Mutex<Vec<CaptureCount>> {
    static CAPTURES: OnceLock<Mutex<Vec<CaptureCount>>> = OnceLock::new();
    CAPTURES.get_or_init(|| Mutex::new(Vec::new()))
}

fn with_captures<R>(state: &Arc<RwLock<ControllerState>>, update: impl FnOnce(&mut u64) -> R) -> R {
    let mut registry = captures().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    registry.retain(|entry| entry.state.strong_count() > 0);
    if let Some(entry) = registry
        .iter_mut()
        .find(|entry| std::ptr::eq(entry.state.as_ptr(), Arc::as_ptr(state)))
    {
        return update(&mut entry.captures);
    }
    let mut count = 0;
    let result = update(&mut count);
    registry.push(CaptureCount { state: Arc::downgrade(state), captures: count });
    result
}

/// Records that `state`'s tree published one child runtime capture.
pub(super) fn observe_capture(state: &Arc<RwLock<ControllerState>>) {
    with_captures(state, |captures| *captures = captures.saturating_add(1));
}

/// Returns how many runtime captures `state`'s tree has published.
pub(super) fn capture_count(state: &Arc<RwLock<ControllerState>>) -> u64 {
    with_captures(state, |captures| *captures)
}
