#!/usr/bin/env python3
"""Install the pinned cargo-unmaintained release with the repository's patch.

The published release aborts a scan at a crate that has only prerelease
versions.  See docs/guides/cargo-unmaintained.md.
"""

from __future__ import annotations

from collections.abc import Mapping
import hashlib
import os
from pathlib import Path
import subprocess
import sys
import tarfile
from tempfile import TemporaryDirectory


REPO_ROOT = Path(__file__).resolve().parent.parent
VERSION = "1.10.0"
CHECKSUM = "cd689aa2eed55d2cf501dad4c2c0ae5a33afaa595f95cf2e8db0a16510594ff7"
CRATE_URL = (
    "https://static.crates.io/crates/cargo-unmaintained/"
    f"cargo-unmaintained-{VERSION}.crate"
)
PATCH_PATH = (
    REPO_ROOT / "patches" / "cargo-unmaintained" / f"{VERSION}-prerelease-only.patch"
)


class InstallError(RuntimeError):
    """Raised when the pinned scanner source cannot be trusted."""


def download(archive: Path) -> None:
    """Download the published crate, retrying transient failures.

    Parameters
    ----------
    archive : Path
        File to write the crate to.

    Raises
    ------
    subprocess.CalledProcessError
        If curl still fails after its retries.
    """
    subprocess.run(
        [
            "curl",
            "--fail",
            "--silent",
            "--show-error",
            "--location",
            "--retry",
            "5",
            "--retry-all-errors",
            "--output",
            str(archive),
            CRATE_URL,
        ],
        check=True,
    )


def verify_checksum(archive: Path, expected: str = CHECKSUM) -> None:
    """Reject an archive that is not the reviewed release.

    Parameters
    ----------
    archive : Path
        Downloaded crate to check.
    expected : str, optional
        SHA-256 digest to require. Defaults to the digest of the pinned release.

    Raises
    ------
    InstallError
        If the archive has a different digest.
    """
    actual = hashlib.sha256(archive.read_bytes()).hexdigest()
    if actual != expected:
        raise InstallError(f"checksum mismatch: expected {expected}, got {actual}")


def prepare_source(archive: Path, directory: Path) -> Path:
    """Unpack the crate and apply the patch exactly.

    Parameters
    ----------
    archive : Path
        Verified crate archive.
    directory : Path
        Directory to unpack into.

    Returns
    -------
    Path
        Root of the patched source.

    Raises
    ------
    tarfile.TarError
        If the archive cannot be unpacked safely.
    subprocess.CalledProcessError
        If any hunk of the patch does not apply.
    """
    with tarfile.open(archive, "r:gz") as crate:
        crate.extractall(directory, filter="data")
    source = directory / f"cargo-unmaintained-{VERSION}"
    subprocess.run(
        [
            "patch",
            f"--directory={source}",
            "--strip=1",
            "--fuzz=0",
            f"--input={PATCH_PATH}",
        ],
        check=True,
    )
    return source


def build_environment(environment: Mapping[str, str]) -> dict[str, str]:
    """Return the environment without the workspace's compiler flags.

    Cargo caps lints for a registry install but not for a path install, so the
    workspace's `-D warnings` must not reach this third-party source.

    Parameters
    ----------
    environment : Mapping[str, str]
        Environment to copy.

    Returns
    -------
    dict[str, str]
        The same variables without `RUSTFLAGS`.
    """
    return {key: value for key, value in environment.items() if key != "RUSTFLAGS"}


def run_patch_tests(source: Path, environment: Mapping[str, str]) -> None:
    """Run the Rust tests that the patch adds to the scanner.

    Parameters
    ----------
    source : Path
        Root of the patched source.
    environment : Mapping[str, str]
        Environment for Cargo.

    Raises
    ------
    subprocess.CalledProcessError
        If the tests do not build or any test fails.
    """
    subprocess.run(
        [
            "cargo",
            "nextest",
            "run",
            "--release",
            "--locked",
            "--lib",
            "-E",
            "test(differs_from_latest)",
        ],
        check=True,
        cwd=source,
        env=environment,
    )


def install(source: Path, environment: Mapping[str, str]) -> None:
    """Build and install the patched scanner with its own lockfile.

    Parameters
    ----------
    source : Path
        Root of the patched source.
    environment : Mapping[str, str]
        Environment for Cargo.

    Raises
    ------
    subprocess.CalledProcessError
        If the scanner does not build or cannot be installed.
    """
    subprocess.run(
        ["cargo", "install", "--locked", "--force", "--path", str(source)],
        check=True,
        env=environment,
    )


def main() -> int:
    """Install the scanner, reporting any failure on standard error.

    Returns
    -------
    int
        Zero on success, or one if any step failed.
    """
    try:
        with TemporaryDirectory() as name:
            directory = Path(name)
            archive = directory / "cargo-unmaintained.crate"
            download(archive)
            verify_checksum(archive)
            source = prepare_source(archive, directory)
            environment = build_environment(os.environ)
            run_patch_tests(source, environment)
            install(source, environment)
    except (
        InstallError,
        OSError,
        subprocess.CalledProcessError,
        tarfile.TarError,
    ) as error:
        print(f"error: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
