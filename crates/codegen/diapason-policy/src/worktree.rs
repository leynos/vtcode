//! Linux observations for the worktree deletion example. No execution authority.

use crate::source::open;
use rustix::fd::{AsFd, BorrowedFd};
use rustix::fs::{AtFlags, Dir, FileType, OFlags, StatxFlags, fstat, statx};

const ENTRY_LIMIT: usize = 1024;
const DEPTH_LIMIT: usize = 32;
const PATH_LIMIT: usize = 4095;

/// Inspect already expanded literal operands relative to an assigned worktree
/// that is also the command's working directory. The host supplies both the
/// directory descriptor and the complete target set. A positive observation
/// is transient. It cannot replace confinement or authorize a subsequent call.
#[must_use]
pub fn observed_inside(root: BorrowedFd<'_>, targets: &[&str]) -> bool {
    inspect_targets(root, "", targets)
}

/// Check the host's effective working directory against its claimed location
/// beneath the assigned root, before and after observing the targets. Use "."
/// for the root. Matching paths alone cannot identify a replaced directory.
/// As with [observed_inside], this observation grants no execution authority.
#[must_use]
pub fn observed_from(root: BorrowedFd<'_>, cwd: BorrowedFd<'_>, relative_cwd: &str, targets: &[&str]) -> bool {
    if relative_cwd != "." && !literal_relative(relative_cwd) {
        return false;
    }
    let Some(expected) = directory_identity(cwd) else {
        return false;
    };
    let matches_cwd = || {
        open(root, relative_cwd, OFlags::PATH | OFlags::DIRECTORY)
            .ok()
            .and_then(|handle| directory_identity(handle.as_fd()))
            == Some(expected)
    };
    let prefix = if relative_cwd == "." {
        String::new()
    } else {
        format!("{relative_cwd}/")
    };
    matches_cwd() && inspect_targets(root, &prefix, targets) && matches_cwd()
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct DirectoryIdentity {
    mount: u64,
    inode: u64,
}

fn directory_identity(fd: BorrowedFd<'_>) -> Option<DirectoryIdentity> {
    let required = StatxFlags::INO | StatxFlags::MNT_ID | StatxFlags::TYPE;
    let info = statx(fd, "", AtFlags::EMPTY_PATH, required).ok()?;
    if info.stx_mask & required.bits() != required.bits()
        || FileType::from_raw_mode(info.stx_mode.into()) != FileType::Directory
    {
        return None;
    }
    Some(DirectoryIdentity { mount: info.stx_mnt_id, inode: info.stx_ino })
}

fn literal_relative(path: &str) -> bool {
    !path.is_empty() && path.len() <= PATH_LIMIT && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

fn inspect_targets(root: BorrowedFd<'_>, prefix: &str, targets: &[&str]) -> bool {
    let mut remaining = ENTRY_LIMIT;
    !targets.is_empty()
        && targets.iter().all(|target| {
            if !literal_relative(target) || prefix.len() + target.len() > PATH_LIMIT {
                return false;
            }
            let path = format!("{prefix}{target}");
            inspect(root, &path, path.split('/').count(), &mut remaining).is_some()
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
