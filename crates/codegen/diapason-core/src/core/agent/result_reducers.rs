//! Token-efficient tool result reducers.
//!
//! Large command results are truncated for context economy. Read results pass
//! through intact so their content, version and continuation stay consistent.

use std::borrow::Cow;

use serde_json::Value;

use crate::config::constants::tools;
use crate::tools::tool_intent;

/// Reduce a tool result to be more token-efficient.
///
/// Dispatches to the appropriate reducer based on the tool name.
pub fn reduce_tool_result(tool_name: &str, result: Value) -> Value {
    let canonical_tool_name = tool_intent::canonical_command_session_tool_name(tool_name).unwrap_or(tool_name);
    match canonical_tool_name {
        // A read result is a contract: its version, content shape, truncation,
        // and continuation fields must travel together. The source read is
        // already bounded; a second line limit here cannot safely advance the
        // continuation without knowing the original request's window.
        tools::READ_FILE => result,
        tools::UNIFIED_EXEC => reduce_command_result(result),
        _ => result,
    }
}

/// Strip TUI-only display fields from a tool result before it enters model
/// context.
///
/// The `view` field produced by `task_tracker` (and its planning-workflow
/// variant) is rendered only by the TUI — branch symbols, status icons, and
/// per-item display lines that duplicate the structured `checklist` already
/// present in the same payload. Sending it to the model wastes tokens on every
/// tracker call, and the waste grows as items accumulate `outcome`/`verify`
/// metadata (observed growing from ~5 KB to ~12 KB per call in session logs,
/// with `view` accounting for ~3 KB of each).
///
/// The TUI reads `view` from the original tool-output `Value` via the
/// pipeline-output / event path, not from the model-facing string this is
/// applied to, so removing it here is display-safe.
///
/// Returns a borrowed value when no stripping is needed (non-tracker tools or
/// results without a `view` field) so the common path pays zero allocation.
pub fn strip_tui_display_fields<'a>(tool_name: &str, value: &'a Value) -> Cow<'a, Value> {
    let canonical = tool_intent::canonical_command_session_tool_name(tool_name).unwrap_or(tool_name);
    if canonical != tools::TASK_TRACKER {
        return Cow::Borrowed(value);
    }
    let Some(obj) = value.as_object() else {
        return Cow::Borrowed(value);
    };
    if !obj.contains_key("view") {
        return Cow::Borrowed(value);
    }
    let mut stripped = obj.clone();
    stripped.remove("view");
    Cow::Owned(Value::Object(stripped))
}

fn reduce_command_result(result: Value) -> Value {
    const MAX_FILE_LINES: usize = 2000;

    let Some(obj) = result.as_object() else {
        return result;
    };
    let stream_key = if obj.get("stdout").and_then(Value::as_str).is_some() {
        "stdout"
    } else {
        "output"
    };
    let Some(stream) = obj.get(stream_key).and_then(Value::as_str) else {
        return result;
    };
    let Some((truncated, lines_count)) = truncate_lines(stream, MAX_FILE_LINES) else {
        return result;
    };

    let mut reduced = obj.clone();
    reduced.insert(stream_key.to_string(), Value::String(truncated));
    reduced.insert("is_truncated".to_string(), Value::Bool(true));
    reduced.insert("original_lines".to_string(), Value::Number(serde_json::Number::from(lines_count as u64)));
    reduced.insert("note".to_string(), Value::String("Command output truncated for context economy.".to_string()));
    Value::Object(reduced)
}

pub fn truncate_lines(text: &str, max_lines: usize) -> Option<(String, usize)> {
    if max_lines == 0 {
        return Some((String::new(), text.lines().count()));
    }

    let mut lines = text.lines();
    let mut total = 0usize;
    let mut out = String::new();
    while let Some(line) = lines.next() {
        total += 1;
        if total <= max_lines {
            if total > 1 {
                out.push('\n');
            }
            out.push_str(line);
            continue;
        }
        total += lines.count();
        return Some((out, total));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;
    use serde_json::json;

    proptest::proptest! {
        #[test]
        fn read_reduction_preserves_content_and_continuation(
            lines in proptest::prop_oneof![0usize..=4096, 1999usize..=2001],
            offset in 0u32..=u32::MAX,
            limit in 1u16..=u16::MAX,
            has_more in proptest::bool::ANY,
            capped in proptest::bool::ANY,
            truncated in proptest::bool::ANY,
            line in "[a-z]{0,40}",
            line_truncated in proptest::bool::ANY,
            reason in "[a-z_]{1,24}",
            kind in "[a-z]{1,16}",
            encoding in "[a-z0-9-]{1,16}",
            hash in "[0-9a-f]{64}",
        ) {
            let mut result = json!({
                "success": true, "path": "read.txt", "content": format!("{line}\n").repeat(lines),
                "is_truncated": truncated, "line_truncated": line_truncated, "truncation_reason": reason,
                "offset": offset, "limit": limit, "has_more": has_more,
                "capped_by_limit": capped, "truncated": truncated,
                "content_kind": kind, "encoding": encoding, "content_hash": hash,
            });
            if has_more {
                result["next_read_args"] = json!({
                    "path": "read.txt", "offset": u64::from(offset) + lines as u64, "limit": limit,
                });
            }
            let reduced = reduce_tool_result(tools::READ_FILE, result.clone());
            proptest::prop_assert_eq!(reduced.get("content_hash"), result.get("content_hash"));
            proptest::prop_assert_eq!(reduced.get("next_read_args"), result.get("next_read_args"));
            proptest::prop_assert_eq!(reduced, result);
        }
    }

    #[rstest]
    #[case::already_partial(json!({
        "has_more": true,
        "next_read_args": { "path": "large.txt", "offset": 2_101, "limit": 400 },
        "truncated": true,
        "truncation_reason": "oversized_line",
        "is_truncated": true,
        "line_truncated": true,
    }))]
    #[case::complete(json!({ "has_more": false }))]
    fn oversized_read_does_not_gain_an_unsafe_second_limit(#[case] contract: Value) {
        let content = (1..=2_100).map(|line| format!("line {line}\n")).collect::<String>();
        let mut result = json!({
            "success": true,
            "path": "large.txt",
            "content": content,
            "content_hash": "sha256:original-version",
            "content_kind": "text",
            "encoding": "utf8",
        });
        result
            .as_object_mut()
            .expect("read object")
            .extend(contract.as_object().expect("contract object").clone());

        // An additional 2,000-line limit would lose the remaining content
        // while any existing continuation would still jump past line 2,100.
        assert_eq!(reduce_tool_result(tools::READ_FILE, result.clone()), result);
    }

    #[test]
    fn strip_view_removes_view_from_task_tracker_result() {
        let result = json!({
            "status": "updated",
            "message": "Item 1 status changed: pending → completed",
            "checklist": { "title": "Demo", "total": 2, "completed": 1, "items": [] },
            "view": { "title": "Demo", "lines": [{ "display": "└ [x] step one" }] },
        });
        let stripped = strip_tui_display_fields("task_tracker", &result);
        assert!(stripped.get("view").is_none(), "view should be removed");
        assert!(stripped.get("checklist").is_some(), "checklist must remain for the model");
        assert_eq!(stripped["status"], "updated");
    }

    #[test]
    fn strip_view_borrows_non_tracker_tools_unchanged() {
        let result = json!({ "status": "ok", "output": "hello" });
        let stripped = strip_tui_display_fields("exec_command", &result);
        assert!(matches!(stripped, Cow::Borrowed(_)), "non-tracker tools should borrow without allocation");
        assert_eq!(stripped.as_ref(), &result);
    }

    #[test]
    fn strip_view_borrows_tracker_result_without_view_field() {
        let result = json!({ "status": "empty", "message": "No active checklist." });
        let stripped = strip_tui_display_fields("task_tracker", &result);
        assert!(
            matches!(stripped, Cow::Borrowed(_)),
            "tracker results without `view` should borrow without allocation"
        );
        assert_eq!(stripped.as_ref(), &result);
    }

    #[test]
    fn strip_view_preserves_checklist_items_and_metadata() {
        let result = json!({
            "status": "ok",
            "checklist": {
                "title": "Plan",
                "total": 2,
                "completed": 0,
                "items": [
                    { "index": 1, "description": "Step A", "status": "pending", "files": ["a.rs"], "outcome": null, "verify": ["cargo check"] },
                    { "index": 2, "description": "Step B", "status": "pending" },
                ],
            },
            "view": { "title": "Plan", "lines": [{ "display": "├ [ ] Step A" }] },
        });
        let stripped = strip_tui_display_fields("task_tracker", &result);
        let items = stripped["checklist"]["items"].as_array().unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["verify"][0], "cargo check");
        assert_eq!(items[1]["description"], "Step B");
        assert!(stripped.get("view").is_none());
    }

    #[test]
    fn strip_view_handles_non_object_result() {
        let result = json!("not an object");
        let stripped = strip_tui_display_fields("task_tracker", &result);
        assert_eq!(stripped.as_ref(), &result);
    }
}
