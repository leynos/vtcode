//! Collect independent policy candidates from literal argv and Bash source.

use super::program_basename;
use diapason_safety::command_safety::shell_parser::{parse_shell_commands_for_policy, policy_word_needs_expansion};

/// Maximum additional shell command strings below the initial input.
const MAX_SHELL_DEPTH: usize = 8;
const AMBIGUOUS: &str = "command syntax could not be evaluated";

#[derive(Default)]
pub(super) struct PolicyCandidates {
    pub(super) denials: Vec<String>,
    pub(super) github_operations: Vec<String>,
}

impl PolicyCandidates {
    pub(super) fn from_argv(argv: &[String]) -> Result<Self, &'static str> {
        let mut candidates = Self::default();
        candidates.collect_command(argv, true, 0)?;
        Ok(candidates.sorted())
    }

    pub(super) fn from_source(source: &str) -> Result<Self, &'static str> {
        let mut candidates = Self::default();
        candidates.collect_source(source, 0)?;
        Ok(candidates.sorted())
    }

    fn sorted(mut self) -> Self {
        self.denials.sort_unstable();
        self.denials.dedup();
        self
    }

    fn collect_source(&mut self, source: &str, depth: usize) -> Result<(), &'static str> {
        if depth > MAX_SHELL_DEPTH {
            return Err(AMBIGUOUS);
        }
        self.denials.push(source.trim().to_owned());
        let Ok(commands) = parse_shell_commands_for_policy(source) else {
            return Err(AMBIGUOUS);
        };
        for words in commands {
            self.collect_command(&words, false, depth)?;
        }
        Ok(())
    }

    fn collect_command(&mut self, words: &[String], literal: bool, depth: usize) -> Result<(), &'static str> {
        self.denials.push(words.join(" "));
        let static_words: Vec<_> = words.iter().map(|word| static_word(word, literal)).collect();
        let normalized_words: Vec<_> = words
            .iter()
            .zip(&static_words)
            .map(|(raw, decoded)| decoded.as_deref().unwrap_or(raw))
            .collect();
        let Some(index) = program_index(&normalized_words)? else {
            return Ok(());
        };
        let program = static_words.get(index).and_then(Option::as_deref).ok_or(AMBIGUOUS)?;
        let basename = program_basename(program);
        let name = if basename.eq_ignore_ascii_case("gh.exe") || (cfg!(windows) && basename.eq_ignore_ascii_case("gh"))
        {
            "gh"
        } else {
            basename
        };
        let args = normalized_words.get(index + 1..).ok_or(AMBIGUOUS)?;
        let static_args = static_words.get(index + 1..).ok_or(AMBIGUOUS)?;
        let normalized = std::iter::once(name).chain(args.iter().copied()).collect::<Vec<_>>().join(" ");
        if name != basename {
            self.denials.push(
                std::iter::once(basename)
                    .chain(args.iter().copied())
                    .collect::<Vec<_>>()
                    .join(" "),
            );
        }
        self.denials.push(normalized.clone());

        match name {
            "gh" => {
                if static_args.iter().any(Option::is_none) {
                    return Err(AMBIGUOUS);
                }
                if !matches!(args, ["--version" | "version"]) {
                    self.github_operations.push(normalized);
                }
            }
            "sh" | "bash" | "zsh" | "dash" | "ksh" | "ksh93" | "mksh" | "ash" => {
                if let Some(source) = shell_source(static_args)? {
                    self.collect_source(source, depth + 1)?;
                }
            }
            "fish" | "cmd" | "cmd.exe" | "powershell" | "powershell.exe" | "pwsh" | "pwsh.exe"
                if !matches!(args, ["--version" | "--help"]) =>
            {
                return Err(AMBIGUOUS);
            }
            "eval" | "source" | "." => return Err(AMBIGUOUS),
            _ => {}
        }
        Ok(())
    }
}

fn static_word(word: &str, literal: bool) -> Option<String> {
    if literal {
        return Some(word.to_owned());
    }
    if policy_word_needs_expansion(word) {
        return None;
    }
    let words = shell_words::split(word).ok()?;
    match <[String; 1]>::try_from(words) {
        Ok([word]) => Some(word),
        Err(_) => None,
    }
}

/// Recognize only options with unambiguous operand positions. A script file,
/// stdin, an unsupported option or dynamically produced source is opaque.
fn shell_source(args: &[Option<String>]) -> Result<Option<&str>, &'static str> {
    let mut args = args.iter().map(Option::as_deref);
    while let Some(arg) = args.next() {
        match arg.ok_or(AMBIGUOUS)? {
            "--version" | "--help" if args.len() == 0 => return Ok(None),
            "--noprofile" | "--norc" => {}
            option => {
                let flags = option.strip_prefix('-').ok_or(AMBIGUOUS)?;
                if flags.is_empty() || !flags.chars().all(|flag| "cefilnuvx".contains(flag)) {
                    return Err(AMBIGUOUS);
                }
                if flags.contains('c') {
                    return args
                        .next()
                        .flatten()
                        .filter(|source| !source.starts_with(['-', '+']))
                        .map(Some)
                        .ok_or(AMBIGUOUS);
                }
            }
        }
    }
    Err(AMBIGUOUS)
}

fn program_index(words: &[&str]) -> Result<Option<usize>, &'static str> {
    let mut index = 0;
    while let Some(&word) = words.get(index) {
        if is_assignment(word) {
            index += 1;
            continue;
        }
        let program = program_basename(word);
        if program == "timeout" {
            index += 1;
            if words.get(index) == Some(&"--") {
                index += 1;
            }
            // Only accept the unambiguous timeout DURATION COMMAND form.
            // Options and expanded durations require a separate parser.
            let duration = words.get(index).ok_or(AMBIGUOUS)?;
            let digits = duration.strip_suffix(['s', 'm', 'h', 'd']).unwrap_or(duration);
            if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(AMBIGUOUS);
            }
            index += 1;
            words.get(index).ok_or(AMBIGUOUS)?;
            continue;
        }
        if !matches!(program, "env" | "nohup" | "command" | "exec" | "time" | "nice") {
            return Ok(Some(index));
        }
        index += 1;
        while let Some(&flag) = words.get(index).filter(|arg| arg.starts_with('-')) {
            index += 1;
            if flag == "--" {
                break;
            }
            match (program, flag) {
                ("env", "-i" | "--ignore-environment" | "-0" | "--null" | "-v" | "--debug")
                | ("command", "-p")
                | ("exec", "-c" | "-l")
                | ("time", "-p") => {}
                ("command", "-v" | "-V") | ("env" | "nohup" | "nice", "--help" | "--version") => {
                    return Ok(None);
                }
                ("env", "-u" | "--unset" | "-C" | "--chdir" | "--argv0")
                | ("nice", "-n" | "--adjustment")
                | ("exec", "-a") => {
                    words.get(index).ok_or(AMBIGUOUS)?;
                    index += 1;
                }
                ("env", _)
                    if flag.starts_with("--unset=") || flag.starts_with("--chdir=") || flag.starts_with("--argv0=") => {
                }
                ("nice", _) if flag.starts_with("--adjustment=") => {}
                // This includes options such as env -S that reparse text.
                _ => return Err(AMBIGUOUS),
            }
        }
    }
    Ok(None)
}

fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        name.chars().next().is_some_and(|ch| ch.is_ascii_alphabetic() || ch == '_')
            && name.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
    })
}
