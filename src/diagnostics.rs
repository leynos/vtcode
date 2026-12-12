//! Process diagnostics must work before argument parsing and without a terminal.
use diapason_commons::ansi::strip_ansi_codes;
use std::io::{self, Write};

/// A worker panic is fatal. Avoid exposing arbitrary panic payloads or
/// creating crash files that may contain request data.
pub(crate) fn install_panic_hook() {
    std::panic::set_hook(Box::new(|_| {
        let _reported = writeln!(io::stderr(), "Error: Diapason encountered an internal failure");
        std::process::exit(1);
    }));
}

fn plain_report(error: &anyhow::Error) -> String {
    let message = format!("Error: {error:?}");
    strip_ansi_codes(&message)
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect()
}

pub(crate) fn report_error(error: &anyhow::Error) {
    let _reported = writeln!(io::stderr(), "{}", plain_report(error));
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    #[rstest]
    #[case("plain", "plain")]
    #[case("\x1b[31mprovider\x1b[0m", "provider")]
    #[case("café\r\x07", "café")]
    fn diagnostic_keeps_context_without_terminal_controls(#[case] body: &str, #[case] expected: &str) {
        let error = anyhow::anyhow!("{body}").context("request failed");
        let report = plain_report(&error);
        assert!(report.starts_with("Error: request failed"));
        assert!(report.contains(expected));
        assert!(!report.chars().any(|c| c.is_control() && !matches!(c, '\n' | '\t')));
    }

    #[rstest]
    fn panic_is_fatal_without_exporting_the_payload() {
        const CHILD: &str = "DIAPASON_TEST_DIAGNOSTICS_CHILD";
        if std::env::var_os(CHILD).is_some() {
            install_panic_hook();
            panic!("PRIVATE_PANIC_CANARY");
        }
        let dir = tempfile::tempdir().unwrap();
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "diagnostics::tests::panic_is_fatal_without_exporting_the_payload",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(1));
        assert_eq!(String::from_utf8(result.stderr).unwrap().trim(), "Error: Diapason encountered an internal failure");
        assert!(!String::from_utf8_lossy(&result.stdout).contains("PRIVATE_PANIC_CANARY"));
        assert!(dir.path().read_dir().unwrap().next().is_none());
    }
}
