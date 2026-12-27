//! Resolves canonical and compatibility paths used to store authentication credentials and sessions.
use anyhow::{Context, Result, anyhow};
use diapason_commons::DiapasonPaths;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use tempfile::Builder;

pub(crate) fn auth_storage_dir(paths: &DiapasonPaths) -> Result<PathBuf> {
    paths.ensure_auth_dir().context("failed to create auth directory")
}

pub(crate) fn legacy_auth_storage_paths(paths: &DiapasonPaths) -> Vec<PathBuf> {
    vec![paths.auth_file()]
}

pub(crate) fn legacy_auth_file_paths(paths: &DiapasonPaths, file_name: &str) -> Result<Vec<PathBuf>> {
    if file_name.is_empty() || file_name.contains('/') || file_name.contains('\\') {
        return Err(anyhow!("invalid legacy auth file name: {file_name}"));
    }

    Ok(vec![paths.auth_dir().join(file_name)])
}

pub(crate) fn write_private_file(path: &Path, contents: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| anyhow!("private file path {} has no parent directory", path.display()))?;
    let _private_parent = DiapasonPaths::ensure_user_dir(parent)
        .with_context(|| format!("failed to validate private file directory {}", parent.display()))?;
    let mut temp = Builder::new()
        .prefix(".tmp.")
        .tempfile_in(parent)
        .with_context(|| format!("failed to create temporary file in {}", parent.display()))?;

    #[cfg(unix)]
    set_private_permissions(temp.as_file(), temp.path())?;
    temp.as_file_mut()
        .write_all(contents)
        .with_context(|| format!("failed to write private file {}", path.display()))?;
    temp.as_file()
        .sync_all()
        .with_context(|| format!("failed to sync private file {}", path.display()))?;

    let _persisted = temp
        .persist(path)
        .with_context(|| format!("failed to persist private file {}", path.display()))?;
    #[cfg(unix)]
    set_private_path_permissions(path)?;
    Ok(())
}

pub(crate) fn read_private_file(path: &Path) -> Result<Option<Vec<u8>>> {
    read_file_with_policy(path, true)
}

/// Reads a rollback-only legacy credential file without weakening the policy
/// for newly-owned credential storage. The caller must migrate the contents
/// into a private destination before treating them as current credentials.
pub(crate) fn read_legacy_file(path: &Path) -> Result<Option<Vec<u8>>> {
    read_file_with_policy(path, false)
}

/// Read a compatibility credential path with the policy for the root it
/// belongs to. Canonical auth files are newly owned and must remain private;
/// files under the preserved legacy root are read-only rollback inputs.
pub(crate) fn read_legacy_compatible_file(paths: &DiapasonPaths, path: &Path) -> Result<Option<Vec<u8>>> {
    let canonical_auth_dir = paths.auth_dir();
    if path.starts_with(canonical_auth_dir) {
        read_private_file(path)
    } else {
        read_legacy_file(path)
    }
}

fn read_file_with_policy(
    path: &Path,
    #[cfg_attr(
        not(unix),
        expect(
            unused_variables,
            reason = "non-Unix targets cannot enforce Unix private permissions"
        )
    )]
    enforce_private_permissions: bool,
) -> Result<Option<Vec<u8>>> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).with_context(|| format!("failed to inspect private file {}", path.display())),
    };
    if metadata.file_type().is_symlink() {
        return Err(anyhow!("refusing to read symlinked private file {}", path.display()));
    }
    if !metadata.is_file() {
        return Err(anyhow!("private credential path is not a regular file: {}", path.display()));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if enforce_private_permissions && metadata.permissions().mode() & 0o077 != 0 {
            return Err(anyhow!("refusing to read private file with unsafe permissions {}", path.display()));
        }
    }

    let mut options = fs::OpenOptions::new();
    let _ = options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let _ = options.custom_flags(nix::libc::O_NOFOLLOW);
    }
    let mut file = options
        .open(path)
        .with_context(|| format!("failed to open private file {}", path.display()))?;
    let mut contents = Vec::new();
    let _ = file
        .read_to_end(&mut contents)
        .with_context(|| format!("failed to read private file {}", path.display()))?;
    Ok(Some(contents))
}

#[cfg(unix)]
fn set_private_permissions(file: &fs::File, path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;

    file.set_permissions(fs::Permissions::from_mode(0o600))
        .with_context(|| format!("failed to set permissions on {}", path.display()))
}

#[cfg(unix)]
fn set_private_path_permissions(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;

    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
        .with_context(|| format!("failed to set permissions on {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AuthStore;
    use tempfile::TempDir;

    #[test]
    fn auth_storage_dir_follows_the_stores_own_directories() {
        let first = TempDir::new().expect("create first root");
        let second = TempDir::new().expect("create second root");

        for root in [&first, &second] {
            let store = AuthStore::in_directory(root.path()).expect("temporary store");
            assert_eq!(
                auth_storage_dir(&store.paths().expect("paths")).expect("resolve auth directory"),
                root.path().join("config/diapason/auth")
            );
        }
    }

    #[test]
    fn compatibility_auth_paths_use_only_canonical_config_directory() {
        let root = TempDir::new().expect("create root");
        let store = AuthStore::in_directory(root.path()).expect("temporary store");
        let auth_dir = root.path().join("config/diapason/auth");

        assert_eq!(legacy_auth_storage_paths(&store.paths().expect("paths")), vec![auth_dir.join("auth.json")]);
        assert_eq!(
            legacy_auth_file_paths(&store.paths().expect("paths"), "session.json")
                .expect("resolve compatibility auth file paths"),
            vec![auth_dir.join("session.json")]
        );
    }

    #[cfg(unix)]
    #[test]
    fn read_private_file_rejects_group_or_world_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir().expect("auth temp directory");
        let path = directory.path().join("auth.json");
        fs::write(&path, "{}\n").expect("auth file");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("unsafe permissions");

        assert!(read_private_file(&path).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn canonical_compatibility_files_require_private_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let root = TempDir::new().expect("create root");
        let store = AuthStore::in_directory(root.path()).expect("temporary store");
        let auth_dir = auth_storage_dir(&store.paths().expect("paths")).expect("auth directory");
        let path = auth_dir.join("legacy-session.json");
        fs::write(&path, "{}\n").expect("credential file");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("unsafe permissions");

        assert!(read_legacy_compatible_file(&store.paths().expect("paths"), &path).is_err());
    }
}
