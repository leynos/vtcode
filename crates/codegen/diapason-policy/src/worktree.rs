//! Linux observations for the worktree deletion example. No execution authority.

use crate::source::open;
use rustix::fd::BorrowedFd;
use rustix::fs::{Dir, FileType, OFlags, fstat};

const ENTRY_LIMIT: usize = 1024;
const DEPTH_LIMIT: usize = 32;
const PATH_LIMIT: usize = 4095;

/// Inspect already expanded literal operands relative to an assigned worktree
/// that is also the command's working directory. The host supplies both the
/// directory descriptor and the complete target set. A positive observation
/// is transient. It cannot replace confinement or authorize a subsequent call.
#[must_use]
pub fn observed_inside(root: BorrowedFd<'_>, targets: &[&str]) -> bool {
    let mut remaining = ENTRY_LIMIT;
    !targets.is_empty()
        && targets.iter().all(|target| {
            !target.is_empty()
                && target.len() <= PATH_LIMIT
                && target.split('/').all(|part| !matches!(part, "" | "." | ".."))
                && inspect(root, target, target.split('/').count(), &mut remaining).is_some()
        })
}

fn inspect(root: BorrowedFd<'_>, path: &str, depth: usize, remaining: &mut usize) -> Option<()> {
    if depth > DEPTH_LIMIT || path.len() > PATH_LIMIT {
        return None;
    }
    *remaining = remaining.checked_sub(1)?;
    // O_PATH avoids reading a file or opening a device. With O_NOFOLLOW the
    // final component can be a symlink descriptor, so check its type too.
    let handle = open(root, path, OFlags::PATH).ok()?;
    let stat = fstat(&handle).ok()?;
    match FileType::from_raw_mode(stat.st_mode) {
        FileType::RegularFile => return Some(()),
        FileType::Directory => {}
        _ => return None,
    }
    let directory = open(&handle, ".", OFlags::RDONLY | OFlags::DIRECTORY).ok()?;
    let mut entries = Dir::new(directory).ok()?;
    for entry in &mut entries {
        let entry = entry.ok()?;
        let name = entry.file_name().to_str().ok()?;
        if !matches!(name, "." | "..") {
            inspect(root, &format!("{path}/{name}"), depth + 1, remaining)?;
        }
    }
    Some(())
}
