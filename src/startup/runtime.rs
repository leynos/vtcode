//! Trusted process-level runtime configuration.

use std::ffi::OsStr;
use std::num::NonZeroUsize;

use anyhow::{Context, Result};

pub(crate) const TOKIO_WORKER_THREADS_ENV: &str = "TOKIO_WORKER_THREADS";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WorkerThreadSource {
    LauncherEnvironment,
    HostDefault,
}

impl WorkerThreadSource {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::LauncherEnvironment => "launcher_environment",
            Self::HostDefault => "host_default",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WorkerThreadResolution {
    pub(crate) worker_threads: usize,
    pub(crate) source: WorkerThreadSource,
}

/// Resolve the process-start environment override against Tokio's host default.
///
/// The caller must capture `TOKIO_WORKER_THREADS` before loading dotenv files so
/// a repository-local file cannot select the host-owned runtime budget.
pub(crate) fn resolve_worker_threads(
    launcher_override: Option<&OsStr>,
    host_default: NonZeroUsize,
) -> Result<WorkerThreadResolution> {
    let Some(raw_override) = launcher_override else {
        return Ok(WorkerThreadResolution {
            worker_threads: host_default.get(),
            source: WorkerThreadSource::HostDefault,
        });
    };

    let raw_override = raw_override
        .to_str()
        .with_context(|| format!("{TOKIO_WORKER_THREADS_ENV} must be valid UTF-8"))?;
    let worker_threads = raw_override
        .parse::<NonZeroUsize>()
        .with_context(|| format!("{TOKIO_WORKER_THREADS_ENV} must be a positive integer"))?;

    Ok(WorkerThreadResolution {
        worker_threads: worker_threads.get(),
        source: WorkerThreadSource::LauncherEnvironment,
    })
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::num::NonZeroUsize;

    use rstest::rstest;

    use super::{TOKIO_WORKER_THREADS_ENV, WorkerThreadSource, resolve_worker_threads};

    #[rstest]
    #[case(None, 8, 8, WorkerThreadSource::HostDefault)]
    #[case(Some("1"), 8, 1, WorkerThreadSource::LauncherEnvironment)]
    #[case(Some("2"), 8, 2, WorkerThreadSource::LauncherEnvironment)]
    fn resolves_worker_thread_count(
        #[case] launcher_override: Option<&str>,
        #[case] host_default: usize,
        #[case] expected_worker_threads: usize,
        #[case] expected_source: WorkerThreadSource,
    ) {
        let host_default = NonZeroUsize::new(host_default).expect("test default is nonzero");
        let launcher_override = launcher_override.map(OsStr::new);

        let resolved = resolve_worker_threads(launcher_override, host_default).expect("count resolves");

        assert_eq!(resolved.worker_threads, expected_worker_threads);
        assert_eq!(resolved.source, expected_source);
    }

    #[rstest]
    #[case("")]
    #[case("workers")]
    #[case("0")]
    #[case("-1")]
    fn rejects_invalid_worker_thread_counts(#[case] launcher_override: &str) {
        let error = resolve_worker_threads(
            Some(OsStr::new(launcher_override)),
            NonZeroUsize::new(8).expect("test default is nonzero"),
        )
        .expect_err("invalid worker count must fail");

        assert!(error.to_string().contains(TOKIO_WORKER_THREADS_ENV));
    }

    #[cfg(unix)]
    #[test]
    fn rejects_non_unicode_worker_thread_count() {
        use std::os::unix::ffi::OsStrExt;

        let error = resolve_worker_threads(
            Some(OsStr::from_bytes(b"\xff")),
            NonZeroUsize::new(8).expect("test default is nonzero"),
        )
        .expect_err("non-Unicode worker count must fail");

        assert!(error.to_string().contains(TOKIO_WORKER_THREADS_ENV));
    }
}
