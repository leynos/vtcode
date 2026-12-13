//! Plain unified diffs for tool previews and protocol updates.

pub use diapason_commons::diff::*;
use std::fmt::Write;

/// Omit end-of-file hints in the unified turn diff.
pub fn format_unified_diff(old: &str, new: &str, mut options: DiffOptions<'_>) -> String {
    options.missing_newline_hint = false;
    compute_plain_diff(old, new, options).formatted
}

/// Keep the original hunk text for structured consumers. Only strip escape
/// sequences from the display string, including file names supplied by tools.
pub fn compute_plain_diff(old: &str, new: &str, options: DiffOptions<'_>) -> DiffBundle {
    compute_diff(old, new, options, format_hunks)
}

fn format_hunks(hunks: &[DiffHunk], options: &DiffOptions<'_>) -> String {
    if hunks.is_empty() {
        return String::new();
    }
    let mut output = String::new();
    if let (Some(old), Some(new)) = (options.old_label, options.new_label) {
        let _ = writeln!(output, "--- {old}\n+++ {new}");
    }
    for hunk in hunks {
        let _ = writeln!(output, "@@ -{},{} +{},{} @@", hunk.old_start, hunk.old_lines, hunk.new_start, hunk.new_lines);
        for line in &hunk.lines {
            let prefix = match line.kind {
                DiffLineKind::Addition => '+',
                DiffLineKind::Deletion => '-',
                DiffLineKind::Context => ' ',
            };
            // Retain the trailing space in existing previews and event payloads.
            let text = line.text.strip_suffix('\n').unwrap_or(&line.text);
            let _ = writeln!(output, "{prefix}{text} ");
            if options.missing_newline_hint && !line.text.ends_with('\n') {
                output.push_str("\\ No newline at end of file \n");
            }
        }
    }
    diapason_commons::ansi::strip_ansi(&output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[rstest::rstest]
    fn plain_diff_preserves_wire_spacing_and_strips_controls() {
        let options = DiffOptions {
            old_label: Some(concat!("\x1b[32m", "old", "\x1b[0m")),
            new_label: Some("new"),
            missing_newline_hint: true,
            ..Default::default()
        };
        let result = format_unified_diff("a\n", "\x1b[31mb\x1b[0m", options);
        pretty_assertions::assert_eq!(result, "--- old\n+++ new\n@@ -1,1 +1,1 @@\n-a \n+b \n");
    }

    #[rstest::rstest]
    fn preview_keeps_missing_newline_hints_only_for_changes() {
        let options = DiffOptions { missing_newline_hint: true, ..Default::default() };
        assert!(compute_plain_diff("same", "same", options.clone()).formatted.is_empty());
        assert!(
            compute_plain_diff("before\n", "after", options)
                .formatted
                .ends_with("+after \n\\ No newline at end of file \n")
        );
    }
}
