//! Application-owned values shared by policy and execution.
//!
//! Outer runtime and protocol adapters depend inward on this crate. It has no
//! adapter dependencies and does not define an external plugin API.

pub mod approval;

use serde_json::{Map, Value, json};

pub mod durable_turn;

/// Command source retains whether the caller supplied shell text or an argv vector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandSource {
    /// Exact shell source, including newlines and quoting.
    Shell(String),
    /// A program and its arguments, kept separate until execution.
    Argv(Vec<String>),
}

/// Built-in operations decoded at the public boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BuiltinInvocation {
    /// Start a command session.
    ExecCommand(CommandSource),
    /// Operate on an existing command session.
    WriteStdin {
        /// Identifier returned by the command session.
        session_id: String,
        /// Write, poll, or wait without an inferred action.
        operation: WriteStdinOperation,
    },
    /// Apply one patch payload.
    ApplyPatch(String),
}

/// Operation selected for an existing command session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteStdinOperation {
    /// Send characters, including an explicitly empty string.
    Write(String),
    /// Observe available output without sending input.
    Poll,
    /// Wait for the session to settle.
    Wait,
}

impl BuiltinInvocation {
    /// Return the registered name corresponding to this built-in invocation.
    #[must_use]
    pub const fn tool_name(&self) -> &'static str {
        match self {
            Self::ExecCommand(_) => "exec_command",
            Self::WriteStdin { .. } => "write_stdin",
            Self::ApplyPatch(_) => "apply_patch",
        }
    }

    /// Project a decoded operation onto the existing executor schema.
    #[must_use]
    pub fn executor_args(&self, original: &Value) -> Value {
        let mut payload = original.as_object().cloned().unwrap_or_default();
        match self {
            Self::ExecCommand(source) => {
                drop(payload.remove("cmd"));
                drop(payload.remove("raw_command"));
                drop(payload.remove("args"));
                payload.retain(|key, _| !key.starts_with("command."));
                drop(payload.insert("action".into(), json!("run")));
                drop(payload.insert(
                    "command".into(),
                    match source {
                        CommandSource::Shell(text) => json!(text),
                        CommandSource::Argv(words) => json!(words),
                    },
                ));
            }
            Self::WriteStdin { session_id, operation } => {
                for key in ["s", "chars", "input", "text"] {
                    drop(payload.remove(key));
                }
                drop(payload.insert("session_id".into(), json!(session_id)));
                let action = match operation {
                    WriteStdinOperation::Write(chars) => {
                        drop(payload.insert("chars".into(), json!(chars)));
                        drop(payload.insert("input".into(), json!(chars)));
                        "write"
                    }
                    WriteStdinOperation::Poll => "poll",
                    WriteStdinOperation::Wait => "wait",
                };
                drop(payload.insert("action".into(), json!(action)));
            }
            Self::ApplyPatch(patch) => {
                drop(payload.remove("patch"));
                drop(payload.insert("input".into(), json!(patch)));
            }
        }
        Value::Object(payload)
    }
}

fn command_word(value: &Value) -> Result<String, &'static str> {
    value
        .as_str()
        .map(str::to_owned)
        .ok_or("command array must contain only strings")
}

fn indexed_argv(payload: &Map<String, Value>, count: usize) -> Result<CommandSource, &'static str> {
    let start = usize::from(!payload.contains_key("command.0"));
    let words = (start..start + count)
        .map(|index| {
            let word = payload
                .get(&format!("command.{index}"))
                .ok_or("command indices must be consecutive")?;
            command_word(word)
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(CommandSource::Argv(words))
}

fn shell_quote_argument(argument: &str) -> String {
    format!("'{}'", argument.replace('\'', "'\\''"))
}

fn command_extra_arguments(payload: &Map<String, Value>) -> Result<Vec<String>, &'static str> {
    let Some(arguments) = payload.get("args") else {
        return Ok(Vec::new());
    };
    arguments
        .as_array()
        .ok_or("args must be an array")?
        .iter()
        .map(|argument| {
            argument
                .as_str()
                .map(str::to_owned)
                .ok_or("args array must contain only strings")
        })
        .collect()
}

fn decode_command(args: &Value) -> Result<CommandSource, &'static str> {
    let payload = args.as_object().ok_or("exec_command requires a JSON object")?;
    if payload.get("action").is_some_and(|value| value.as_str() != Some("run")) {
        return Err("exec_command action must be run");
    }
    let mut sources = ["command", "cmd", "raw_command"].into_iter().filter_map(|key| payload.get(key));
    let indexed = payload.keys().filter(|key| key.starts_with("command.")).count();
    let mut source = match (sources.next(), sources.next(), indexed) {
        (Some(Value::String(text)), None, 0) => CommandSource::Shell(text.clone()),
        (Some(Value::Array(values)), None, 0) => {
            CommandSource::Argv(values.iter().map(command_word).collect::<Result<_, _>>()?)
        }
        (Some(_), None, 0) => return Err("command must be a string or array of strings"),
        (None, None, 0) => return Err("Missing required argument: command"),
        (None, None, 1..) => indexed_argv(payload, indexed)?,
        _ => return Err("exec_command requires exactly one command source"),
    };
    let extra = command_extra_arguments(payload)?;
    if !extra.is_empty() {
        match &mut source {
            CommandSource::Shell(text) => {
                text.push(' ');
                text.push_str(
                    &extra
                        .iter()
                        .map(|argument| shell_quote_argument(argument))
                        .collect::<Vec<_>>()
                        .join(" "),
                );
            }
            CommandSource::Argv(words) => words.extend(extra),
        }
    }
    Ok(source)
}

/// Decode built-in aliases without allowing a later stage to choose a different value.
pub fn decode_builtin(tool_name: &str, args: &Value) -> Result<Option<BuiltinInvocation>, &'static str> {
    match tool_name {
        "exec_command" => decode_command(args).map(BuiltinInvocation::ExecCommand).map(Some),
        "write_stdin" => {
            let payload = args.as_object().ok_or("write_stdin requires a JSON object")?;
            if payload
                .get("session_id")
                .zip(payload.get("s"))
                .is_some_and(|(long, short)| long != short)
            {
                return Err("write_stdin session aliases conflict");
            }
            let session_id = payload
                .get("session_id")
                .or_else(|| payload.get("s"))
                .and_then(Value::as_str)
                .filter(|value| !value.trim().is_empty())
                .ok_or("write_stdin: Missing required argument: session_id")?
                .to_owned();
            let operation = match write_stdin_dispatch(args)? {
                WriteStdinDispatch::Write => WriteStdinOperation::Write(
                    payload
                        .get("chars")
                        .and_then(Value::as_str)
                        .ok_or("write_stdin requires string chars")?
                        .to_owned(),
                ),
                WriteStdinDispatch::Poll => WriteStdinOperation::Poll,
                WriteStdinDispatch::Wait => WriteStdinOperation::Wait,
            };
            Ok(Some(BuiltinInvocation::WriteStdin { session_id, operation }))
        }
        "apply_patch" => {
            let input = args.get("input").and_then(Value::as_str);
            let alias = args.get("patch").and_then(Value::as_str);
            // Preserve the public two-field compatibility rule, then carry
            // only the selected payload across admission and dispatch.
            let patch = match (input, alias) {
                (Some(i), Some(p)) if looks_like_patch(p) && !looks_like_patch(i) => Some(p),
                (Some(i), _) => Some(i),
                (None, Some(p)) => Some(p),
                (None, None) => args.as_str(),
            }
            .ok_or("apply_patch requires a string patch")?;
            Ok(Some(BuiltinInvocation::ApplyPatch(patch.to_owned())))
        }
        _ => Ok(None),
    }
}

fn looks_like_patch(text: &str) -> bool {
    let trimmed = text.trim_start();
    trimmed.starts_with("*** Begin Patch")
        || trimmed.starts_with("*** Update File:")
        || trimmed.starts_with("*** Add File:")
        || trimmed.starts_with("*** Delete File:")
}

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
    let mut input: Option<&Value> = None;
    for key in ["chars", "input", "text"] {
        if let Some(value) = payload.get(key) {
            if !value.is_string() {
                if key == "chars" {
                    return Err("write_stdin requires string chars");
                }
                return Err("write_stdin input aliases must be strings");
            }
            if input.is_some_and(|previous| previous != value) {
                return Err("write_stdin input aliases conflict");
            }
            input = Some(value);
        }
    }
    if let Some(action_value) = payload.get("action") {
        return explicit_dispatch(payload, action_value.as_str().ok_or("write_stdin action must be a string")?);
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

fn explicit_dispatch(payload: &Map<String, Value>, action: &str) -> Result<WriteStdinDispatch, &'static str> {
    let input = payload
        .get("chars")
        .or_else(|| payload.get("input"))
        .or_else(|| payload.get("text"));
    if action.eq_ignore_ascii_case("poll") {
        return match input {
            None => Ok(WriteStdinDispatch::Poll),
            Some(v) if v.as_str() == Some("") => Ok(WriteStdinDispatch::Poll),
            Some(_) => Err("write_stdin poll cannot include nonempty chars"),
        };
    }
    if action.eq_ignore_ascii_case("wait") {
        return input.map_or(Ok(WriteStdinDispatch::Wait), |_| Err("write_stdin wait cannot include chars"));
    }
    if action.eq_ignore_ascii_case("write") {
        return payload
            .get("chars")
            .and_then(Value::as_str)
            .map(|_| WriteStdinDispatch::Write)
            .ok_or("write_stdin action write requires string chars");
    }
    Err("write_stdin action must be write, poll, or wait")
}

#[cfg(test)]
mod tests {
    use super::{BuiltinInvocation, CommandSource, WriteStdinOperation, decode_builtin};
    use serde_json::json;

    #[test]
    fn indexed_commands_require_one_contiguous_source() {
        let args = json!({"command.1":"printf","command.2":"hello world"});
        let command = decode_builtin("exec_command", &args).unwrap().unwrap();
        assert_eq!(command.executor_args(&args)["command"], json!(["printf", "hello world"]));
        assert!(decode_builtin("exec_command", &json!({"cmd":"pwd","command.2":"extra"})).is_err());
        assert!(decode_builtin("exec_command", &json!({"command.0":"pwd","command.2":"extra"})).is_err());
        assert!(decode_builtin("write_stdin", &json!({"session_id":"x","action":"poll","chars":42})).is_err());
    }

    #[test]
    fn command_aliases_preserve_shell_text_and_argv_shape() {
        let shell = "cat <<'EOF'\nhello world\nEOF\n";
        for key in ["cmd", "command"] {
            let mut args = json!({});
            args[key] = json!(shell);
            let invocation = decode_builtin("exec_command", &args).unwrap().unwrap();
            assert_eq!(invocation, BuiltinInvocation::ExecCommand(CommandSource::Shell(shell.into())));
            assert_eq!(invocation.executor_args(&args)["command"], shell);
        }
        let args = json!({"command": ["printf", "%s\\n", "hello world"]});
        let invocation = decode_builtin("exec_command", &args).unwrap().unwrap();
        assert_eq!(
            invocation,
            BuiltinInvocation::ExecCommand(CommandSource::Argv(vec![
                "printf".into(),
                "%s\\n".into(),
                "hello world".into()
            ],))
        );
        assert_eq!(invocation.executor_args(&args)["command"], args["command"]);
        assert!(decode_builtin("exec_command", &json!({"cmd":"a", "command":"b"})).is_err());
        assert!(decode_builtin("exec_command", &json!({"cmd":"a", "action":"poll"})).is_err());
    }

    #[test]
    fn appended_command_arguments_are_canonical_before_policy_and_execution() {
        let shell = json!({"cmd":"sed", "args":["-i", "s/a/b/", "file.txt"]});
        let invocation = decode_builtin("exec_command", &shell).unwrap().unwrap();
        assert_eq!(
            invocation,
            BuiltinInvocation::ExecCommand(CommandSource::Shell("sed '-i' 's/a/b/' 'file.txt'".into()))
        );
        let projected = invocation.executor_args(&shell);
        assert_eq!(projected["command"], "sed '-i' 's/a/b/' 'file.txt'");
        assert!(projected.get("args").is_none());
        assert_eq!(invocation.executor_args(&projected), projected);

        let argv = json!({"command":["sed"], "args":["-i", "s/a/b/", "file.txt"]});
        let invocation = decode_builtin("exec_command", &argv).unwrap().unwrap();
        assert_eq!(
            invocation,
            BuiltinInvocation::ExecCommand(CommandSource::Argv(vec![
                "sed".into(),
                "-i".into(),
                "s/a/b/".into(),
                "file.txt".into()
            ]))
        );
        let projected = invocation.executor_args(&argv);
        assert_eq!(projected["command"], json!(["sed", "-i", "s/a/b/", "file.txt"]));
        assert!(projected.get("args").is_none());

        assert!(decode_builtin("exec_command", &json!({"cmd":"sed", "args":"-i"})).is_err());
        assert!(decode_builtin("exec_command", &json!({"cmd":"sed", "args":["-i", 1]})).is_err());
    }

    #[test]
    fn write_stdin_operations_are_unambiguous() {
        let explicit_empty = json!({"session_id":"s1", "action":"write", "chars":""});
        assert_eq!(
            decode_builtin("write_stdin", &explicit_empty).unwrap(),
            Some(BuiltinInvocation::WriteStdin {
                session_id: "s1".into(),
                operation: WriteStdinOperation::Write(String::new())
            })
        );
        let poll = json!({"session_id":"s1", "chars":""});
        let invocation = decode_builtin("write_stdin", &poll).unwrap().unwrap();
        assert_eq!(invocation.executor_args(&poll)["action"], "poll");
        let wait = json!({"session_id":"s1", "action":"wait"});
        assert_eq!(
            decode_builtin("write_stdin", &wait).unwrap(),
            Some(BuiltinInvocation::WriteStdin {
                session_id: "s1".into(),
                operation: WriteStdinOperation::Wait
            })
        );
        assert!(decode_builtin("write_stdin", &json!({"session_id":"s1", "action":"poll", "chars":"x"})).is_err());
        assert!(decode_builtin("write_stdin", &json!({"session_id":"s1", "action":"wait", "chars":""})).is_err());
        let write = decode_builtin("write_stdin", &explicit_empty).unwrap().unwrap();
        let canonical = write.executor_args(&explicit_empty);
        assert_eq!(canonical["input"], "");
        assert_eq!(write.executor_args(&canonical), canonical);
        assert!(
            decode_builtin(
                "write_stdin",
                &json!({"session_id":"s1", "action":"write",
            "chars":"x", "input":"y"})
            )
            .is_err()
        );
    }

    #[test]
    fn write_stdin_rejects_contradictory_text_before_projection() {
        for args in [
            json!({"session_id":"s1", "action":"poll", "text":"unexpected input"}),
            json!({"session_id":"s1", "action":"wait", "text":""}),
            json!({"session_id":"s1", "action":"poll", "text":42}),
            json!({"session_id":"s1", "action":"write", "chars":"safe", "text":"unsafe"}),
            json!({"session_id":"s1", "action":"write", "chars":"safe", "input":"safe", "text":"unsafe"}),
        ] {
            assert!(decode_builtin("write_stdin", &args).is_err(), "{args}");
        }

        let matching = json!({"session_id":"s1", "action":"write", "chars":"safe", "text":"safe"});
        let invocation = decode_builtin("write_stdin", &matching).unwrap().unwrap();
        let projected = invocation.executor_args(&matching);
        assert_eq!(projected["chars"], "safe");
        assert!(projected.get("text").is_none());
    }

    #[test]
    fn patch_payload_has_one_executor_field() {
        let args = json!({"patch":"*** Begin Patch\n*** End Patch"});
        let invocation = decode_builtin("apply_patch", &args).unwrap().unwrap();
        let projected = invocation.executor_args(&args);
        assert!(projected.get("patch").is_none());
        assert_eq!(projected["input"], args["patch"]);
        assert_eq!(invocation.executor_args(&projected), projected);
    }

    #[test]
    fn patch_aliases_select_compatible_payload_once() {
        let patch = "*** Begin Patch\n*** End Patch";
        for args in [
            json!({"input":"raw contents", "patch":patch}),
            json!({"input":patch, "patch":"raw contents"}),
            json!({"input":"fallback", "patch":"also raw"}),
        ] {
            let invocation = decode_builtin("apply_patch", &args).unwrap().unwrap();
            let projected = invocation.executor_args(&args);
            let expected = if args["input"] == "fallback" { "fallback" } else { patch };
            assert_eq!(projected["input"], expected);
            assert!(projected.get("patch").is_none());
            assert_eq!(decode_builtin("apply_patch", &projected).unwrap().unwrap(), invocation);
        }
    }
}
