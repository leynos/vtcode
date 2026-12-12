//! Descriptor-relative admission of a single Linux policy unit directory.

use crate::manifest::{MAX_FILES, MAX_MANIFEST_BYTES, Manifest, ManifestError};
use rustix::fd::AsFd;
use rustix::fs::{Dir, FileType, Mode, OFlags, ResolveFlags, fstat, openat2};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::Read;

const MAX_FILE_BYTES: usize = 256 * 1024;
const MAX_TOTAL_BYTES: usize = 1024 * 1024;
const MAX_DEPTH: usize = 32;
const MAX_ENTRIES: usize = MAX_FILES * (MAX_DEPTH + 1) + 1;
const RESOLVE: ResolveFlags = ResolveFlags::BENEATH
    .union(ResolveFlags::NO_SYMLINKS)
    .union(ResolveFlags::NO_XDEV);
const DIGEST_DOMAIN: &[u8] = b"diapason-policy-source-v1\0";

/// Stable admission failure; path and parser text are deliberately omitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceError {
    /// A descriptor operation failed, including unsupported `openat2`.
    Io,
    /// The manifest did not pass structural admission.
    Manifest(ManifestError),
    /// The directory differs from the manifest or contains an unsafe entry.
    Entries,
    /// A byte or file count ceiling was exceeded.
    Limit,
    /// A JSON data or fixture file is malformed or contains duplicate keys.
    Json,
}

impl std::fmt::Display for SourceError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "policy source admission failed: {self:?}")
    }
}

impl std::error::Error for SourceError {}

/// An admitted, immutable in-memory snapshot of a policy unit.
#[derive(Debug)]
pub struct Source {
    manifest: Manifest,
    files: BTreeMap<String, Vec<u8>>,
    digest: String,
}

impl Source {
    /// Load one trusted unit directory through its open descriptor.
    pub fn load(root: impl AsFd) -> Result<Self, SourceError> {
        let root = root.as_fd();
        let root_stat = fstat(root).map_err(|_error| SourceError::Io)?;
        if FileType::from_raw_mode(root_stat.st_mode) != FileType::Directory {
            return Err(SourceError::Entries);
        }

        let manifest_bytes = read_file(root, "manifest.json", MAX_MANIFEST_BYTES)?;
        let manifest = Manifest::parse(&manifest_bytes).map_err(SourceError::Manifest)?;
        let declared: BTreeSet<String> = manifest.files().map(str::to_owned).collect();
        if declared.len() > MAX_FILES {
            return Err(SourceError::Limit);
        }
        let mut directories = BTreeSet::new();
        for path in &declared {
            for (index, _) in path.match_indices('/') {
                let _new = directories.insert(path.get(..index).ok_or(SourceError::Entries)?.to_owned());
            }
        }
        let mut entries = 0;
        scan(root, "", &declared, &directories, 0, &mut entries)?;

        let mut total = manifest_bytes.len();
        let mut files = BTreeMap::from([("manifest.json".to_owned(), manifest_bytes)]);
        for path in declared {
            let bytes = read_file(root, &path, MAX_FILE_BYTES)?;
            total = total.checked_add(bytes.len()).ok_or(SourceError::Limit)?;
            if total > MAX_TOTAL_BYTES {
                return Err(SourceError::Limit);
            }
            if path.ends_with(".json") && !crate::strict_json::valid_object(&bytes) {
                return Err(SourceError::Json);
            }
            if path.ends_with(".rego") && std::str::from_utf8(&bytes).is_err() {
                return Err(SourceError::Entries);
            }
            let _previous = files.insert(path, bytes);
        }

        let mut hasher = Sha256::new();
        hasher.update(DIGEST_DOMAIN);
        for (name, bytes) in &files {
            hasher.update((name.len() as u64).to_be_bytes());
            hasher.update(name.as_bytes());
            hasher.update((bytes.len() as u64).to_be_bytes());
            hasher.update(bytes);
        }
        Ok(Self {
            manifest,
            files,
            digest: format!("sha256:{}", hex::encode(hasher.finalize())),
        })
    }

    /// Validated declarations for this snapshot.
    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    /// Cached bytes keyed by relative path, including `manifest.json`.
    pub fn files(&self) -> &BTreeMap<String, Vec<u8>> {
        &self.files
    }

    /// Domain-separated digest of the manifest and every declared file.
    pub fn digest(&self) -> &str {
        &self.digest
    }
}

pub(crate) fn open<Fd: AsFd>(root: Fd, path: &str, flags: OFlags) -> Result<rustix::fd::OwnedFd, SourceError> {
    openat2(root, path, flags | OFlags::CLOEXEC | OFlags::NOFOLLOW, Mode::empty(), RESOLVE)
        .map_err(|_error| SourceError::Io)
}

fn read_file(root: impl AsFd, path: &str, limit: usize) -> Result<Vec<u8>, SourceError> {
    // NONBLOCK prevents a substituted FIFO from hanging before fstat rejects it.
    let fd = open(root, path, OFlags::RDONLY | OFlags::NONBLOCK)?;
    let stat = fstat(&fd).map_err(|_error| SourceError::Io)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile || stat.st_nlink != 1 {
        return Err(SourceError::Entries);
    }
    if u64::try_from(stat.st_size).map_err(|_error| SourceError::Limit)? > limit as u64 {
        return Err(SourceError::Limit);
    }
    let mut bytes = Vec::new();
    let _read = File::from(fd)
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_error| SourceError::Io)?;
    if bytes.len() > limit {
        return Err(SourceError::Limit);
    }
    Ok(bytes)
}

fn scan(
    root: impl AsFd,
    directory: &str,
    declared: &BTreeSet<String>,
    directories: &BTreeSet<String>,
    depth: usize,
    entries: &mut usize,
) -> Result<(), SourceError> {
    if depth > MAX_DEPTH {
        return Err(SourceError::Limit);
    }
    let root = root.as_fd();
    let fd = open(root, if directory.is_empty() { "." } else { directory }, OFlags::RDONLY | OFlags::DIRECTORY)?;
    let mut stream = Dir::new(fd).map_err(|_error| SourceError::Io)?;
    let mut seen = BTreeSet::new();
    for entry in &mut stream {
        let entry = entry.map_err(|_error| SourceError::Io)?;
        let name = entry.file_name().to_str().map_err(|_error| SourceError::Entries)?;
        if name == "." || name == ".." {
            continue;
        }
        *entries = entries.checked_add(1).ok_or(SourceError::Limit)?;
        if *entries > MAX_ENTRIES {
            return Err(SourceError::Limit);
        }
        let path = if directory.is_empty() {
            name.to_owned()
        } else {
            format!("{directory}/{name}")
        };
        if !seen.insert(name.to_owned()) {
            return Err(SourceError::Entries);
        }
        if directories.contains(&path) {
            let child = open(root, &path, OFlags::RDONLY | OFlags::DIRECTORY)?;
            if FileType::from_raw_mode(fstat(&child).map_err(|_error| SourceError::Io)?.st_mode) != FileType::Directory
            {
                return Err(SourceError::Entries);
            }
            scan(root, &path, declared, directories, depth + 1, entries)?;
        } else if declared.contains(&path) || path == "manifest.json" {
            // A directory entry is checked again on the opened descriptor when read.
            if entry.file_type() != FileType::RegularFile && entry.file_type() != FileType::Unknown {
                return Err(SourceError::Entries);
            }
        } else {
            return Err(SourceError::Entries);
        }
    }
    let expected = declared
        .iter()
        .filter_map(|path| immediate_child(path, directory))
        .chain(directories.iter().filter_map(|path| immediate_child(path, directory)))
        .chain(if directory.is_empty() {
            Some("manifest.json")
        } else {
            None
        });
    if seen != expected.map(str::to_owned).collect() {
        return Err(SourceError::Entries);
    }
    Ok(())
}

fn immediate_child<'a>(path: &'a str, directory: &str) -> Option<&'a str> {
    let suffix = if directory.is_empty() {
        path
    } else {
        path.strip_prefix(directory)?.strip_prefix('/')?
    };
    (!suffix.contains('/')).then_some(suffix)
}
