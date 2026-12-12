//! Application-owned values shared by policy and execution.
//!
//! Outer runtime and protocol adapters depend inward on this crate. It has no
//! adapter dependencies and does not define an external plugin API.

use serde_json::Value;

/// Operation selected by a `write_stdin` request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteStdinDispatch {
    /// Send the supplied characters, including an explicitly empty string.
    Write,
    /// Observe an existing session without writing.
    Poll,
    /// Wait for the session to settle.
    Wait,
}

impl WriteStdinDispatch {
    /// The legacy command-session action used by the outer adapter.
    #[must_use]
    pub const fn command_session_action(self) -> &'static str {
        match self {
            Self::Write => "write",
            Self::Poll => "poll",
            Self::Wait => "wait",
        }
    }
}

/// Decode the existing public `write_stdin` shape once for policy and execution.
/// An invalid request cannot be classified as a read-only poll.
pub fn write_stdin_dispatch(args: &Value) -> Result<WriteStdinDispatch, &'static str> {
    let payload = args.as_object().ok_or("write_stdin requires a JSON object")?;
    if let Some(action_value) = payload.get("action") {
        let action = action_value.as_str().ok_or("write_stdin action must be a string")?;
        if action.eq_ignore_ascii_case("poll") {
            return Ok(WriteStdinDispatch::Poll);
        }
        if action.eq_ignore_ascii_case("wait") {
            return Ok(WriteStdinDispatch::Wait);
        }
        if action.eq_ignore_ascii_case("write") {
            let _chars = payload
                .get("chars")
                .and_then(Value::as_str)
                .ok_or("write_stdin action write requires string chars")?;
            return Ok(WriteStdinDispatch::Write);
        }
        return Err("write_stdin action must be write, poll, or wait");
    }
    let chars = payload
        .get("chars")
        .and_then(Value::as_str)
        .ok_or("write_stdin requires string chars")?;

    if chars.is_empty() {
        Ok(WriteStdinDispatch::Poll)
    } else {
        Ok(WriteStdinDispatch::Write)
    }
}
