use hashbrown::HashMap;
use std::io::{self, Write};
use std::time::Instant;

/// Ollama model pull functionality with progress reporting.
/// Adapted from OpenAI Codex's codex-ollama/src/pull.rs.
/// Events emitted while pulling a model from Ollama.
#[derive(Debug, Clone)]
pub enum OllamaPullEvent {
    /// A human-readable status message (e.g., "verifying", "writing").
    Status(String),
    /// Byte-level progress update for a specific layer digest.
    ChunkProgress {
        digest: String,
        total: Option<u64>,
        completed: Option<u64>,
    },
    /// The pull finished successfully.
    Success,
    /// Error event with a message.
    Error(String),
}

/// A progress reporter for pull operations.
///
/// `Send` is required so pull progress can run inside the `Send` provider
/// futures (e.g. `ensure_oss_ready` invoked from `OllamaProvider::generate`).
pub trait OllamaPullProgressReporter: Send {
    fn on_event(&mut self, event: &OllamaPullEvent) -> io::Result<()>;
}

/// Writes plain-text pull progress to stderr, one line per update.
#[derive(Default)]
pub struct CliPullProgressReporter {
    last_completed_sum: u64,
    last_reported_percent: Option<u8>,
    last_instant: Option<Instant>,
    totals_by_digest: HashMap<String, (u64, u64)>,
}

impl CliPullProgressReporter {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    fn format_event(&mut self, event: &OllamaPullEvent) -> Option<String> {
        match event {
            OllamaPullEvent::Status(status) => {
                if status.eq_ignore_ascii_case("pulling manifest") {
                    return None;
                }
                Some(sanitize_status(status))
            }
            OllamaPullEvent::ChunkProgress { digest, total, completed } => {
                let progress = self.totals_by_digest.entry(digest.clone()).or_default();
                if let Some(total) = total {
                    progress.0 = *total;
                }
                if let Some(completed) = completed {
                    progress.1 = *completed;
                }

                let (sum_total, sum_completed) = self.totals_by_digest.values().fold(
                    (0_u64, 0_u64),
                    |(total, completed), (next_total, next_completed)| {
                        (total.saturating_add(*next_total), completed.saturating_add(*next_completed))
                    },
                );

                if sum_total == 0 {
                    return None;
                }

                let percent = u8::try_from(u128::from(sum_completed) * 100 / u128::from(sum_total))
                    .unwrap_or(100)
                    .min(100);
                if self.last_reported_percent == Some(percent) {
                    return None;
                }

                let now = Instant::now();
                let elapsed = self
                    .last_instant
                    .replace(now)
                    .map_or(0.0, |last| now.duration_since(last).as_secs_f64().max(0.001));
                let bytes_per_second = if elapsed > 0.0 {
                    sum_completed.saturating_sub(self.last_completed_sum) as f64 / elapsed
                } else {
                    0.0
                };
                self.last_completed_sum = sum_completed;
                self.last_reported_percent = Some(percent);

                let completed_gb = sum_completed as f64 / (1024.0 * 1024.0 * 1024.0);
                let total_gb = sum_total as f64 / (1024.0 * 1024.0 * 1024.0);
                let speed_mb_s = bytes_per_second / (1024.0 * 1024.0);
                Some(format!("Downloading model: {completed_gb:.2}/{total_gb:.2} GB ({percent}%) {speed_mb_s:.1} MB/s"))
            }
            OllamaPullEvent::Error(_) => None,
            OllamaPullEvent::Success => Some("Model download complete.".to_string()),
        }
    }
}

impl OllamaPullProgressReporter for CliPullProgressReporter {
    fn on_event(&mut self, event: &OllamaPullEvent) -> io::Result<()> {
        if let Some(line) = self.format_event(event) {
            writeln!(io::stderr().lock(), "{line}")?;
        }
        Ok(())
    }
}

fn sanitize_status(status: &str) -> String {
    status
        .chars()
        .map(|character| if character.is_control() { ' ' } else { character })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    #[rstest]
    #[case("verifying", "verifying")]
    #[case("pulling\u{1b}[31m model", "pulling [31m model")]
    #[case("status\r\nnext", "status  next")]
    fn status_output_is_plain_text(#[case] status: &str, #[case] expected: &str) {
        let mut reporter = CliPullProgressReporter::new();
        let output = reporter.format_event(&OllamaPullEvent::Status(status.to_string())).unwrap();

        assert_eq!(output, expected);
        assert!(output.chars().all(|character| !character.is_control()));
    }

    #[rstest]
    fn pull_progress_is_reported_as_plain_text_lines() {
        let mut reporter = CliPullProgressReporter::new();
        let output = reporter
            .format_event(&OllamaPullEvent::ChunkProgress {
                digest: "sha256:layer".to_string(),
                total: Some(1_000_000_000),
                completed: Some(500_000_000),
            })
            .unwrap();

        assert!(output.contains("Downloading model:"));
        assert!(output.contains("(50%)"));
        assert!(output.chars().all(|character| !character.is_control()));
    }

    #[rstest]
    fn repeated_percentage_updates_are_coalesced() {
        let mut reporter = CliPullProgressReporter::new();
        let event = OllamaPullEvent::ChunkProgress {
            digest: "sha256:layer".to_string(),
            total: Some(100),
            completed: Some(50),
        };

        assert!(reporter.format_event(&event).is_some());
        assert!(reporter.format_event(&event).is_none());
    }
}
