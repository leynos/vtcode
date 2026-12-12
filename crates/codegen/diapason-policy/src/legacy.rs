//! Source-tagged compatibility facts for the supervised migration probe.
//! No command text, argument, environment value or pattern enters Rego.
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};

const INPUT_LIMIT: u64 = 64 * 1024;
const RULE_LIMIT: usize = 256;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    schema_version: u8,
    expected: Verdict,
    command: Command,
}

#[derive(Deserialize)]
#[serde(tag = "family", rename_all = "snake_case", deny_unknown_fields)]
enum Command {
    Agent {
        text: String,
        deny_regex: Vec<String>,
        deny_glob: Vec<String>,
    },
    Inventory {
        text: String,
        config: Box<Config>,
        environment: Box<Environment>,
    },
    Argv {
        words: Vec<String>,
        rules: Vec<Prefix>,
    },
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Config {
    allow_list: Vec<String>,
    deny_list: Vec<String>,
    allow_glob: Vec<String>,
    deny_glob: Vec<String>,
    allow_regex: Vec<String>,
    deny_regex: Vec<String>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "SCREAMING_SNAKE_CASE")]
struct Environment {
    diapason_commands_allow_list: String,
    diapason_commands_deny_list: String,
    diapason_commands_allow_glob: String,
    diapason_commands_deny_glob: String,
    diapason_commands_allow_regex: String,
    diapason_commands_deny_regex: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Prefix {
    pattern: Vec<String>,
    decision: Verdict,
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Verdict {
    Allow,
    Forbidden,
    Prompt,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Origin {
    Agent,
    Config,
    Environment,
    TokenPolicy,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Dialect {
    TextPrefix,
    Regex,
    Glob,
    TokenPrefix,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Identity {
    #[serde(skip_serializing_if = "Option::is_none")]
    segment: Option<usize>,
    origin: Origin,
    dialect: Dialect,
    index: usize,
    decision: Verdict,
}

#[derive(Serialize)]
struct Fact {
    id: Identity,
    matched: bool,
    malformed: bool,
}

#[derive(Serialize)]
struct Facts {
    deny_first: bool,
    blank: bool,
    rules: Vec<Fact>,
}

impl Facts {
    fn push(&mut self, id: Identity, result: Option<bool>) -> Option<()> {
        if self.rules.len() >= RULE_LIMIT {
            return None;
        }
        self.rules.push(Fact {
            id,
            matched: result.unwrap_or(false),
            malformed: result.is_none(),
        });
        Some(())
    }

    fn import(command: Command) -> Option<Self> {
        match command {
            Command::Agent { text, deny_regex, deny_glob } => Self::agent(&text, deny_regex, deny_glob),
            Command::Argv { words, rules } => {
                let mut facts = Self { deny_first: false, blank: false, rules: Vec::new() };
                for (index, rule) in rules.into_iter().enumerate() {
                    let id = Identity {
                        origin: Origin::TokenPolicy,
                        segment: None,
                        dialect: Dialect::TokenPrefix,
                        index,
                        decision: rule.decision,
                    };
                    facts.push(id, Some(words.starts_with(&rule.pattern)))?;
                }
                Some(facts)
            }
            Command::Inventory { text, config, environment } => Self::inventory(text.trim(), *config, *environment),
        }
    }

    fn agent(text: &str, regexes: Vec<String>, globs: Vec<String>) -> Option<Self> {
        // Preserve the legacy checker's literal splitting even inside quotes.
        let splitter = Regex::new(r"&&|\|\||;").ok()?;
        let segments = splitter.split(text).map(str::trim).collect::<Vec<_>>();
        let mut facts = Self { deny_first: true, blank: false, rules: Vec::new() };
        for (dialect, patterns) in [(Dialect::Regex, regexes), (Dialect::Glob, globs)] {
            for (index, pattern) in patterns.into_iter().enumerate() {
                if pattern.is_empty() {
                    continue;
                }
                let compiled = compile(dialect, &pattern);
                let segment = compiled
                    .as_ref()
                    .and_then(|re| segments.iter().position(|word| !word.is_empty() && re.is_match(word)));
                let id = Identity {
                    origin: Origin::Agent,
                    dialect,
                    decision: Verdict::Forbidden,
                    index,
                    segment,
                };
                facts.push(id, compiled.map(|_| segment.is_some()))?;
            }
        }
        // The first denied segment precedes the per-segment dialect order.
        facts.rules.sort_by_key(|fact| fact.id.segment.unwrap_or(usize::MAX));
        Some(facts)
    }

    fn inventory(text: &str, config: Config, env: Environment) -> Option<Self> {
        use Dialect::{Glob, Regex, TextPrefix};
        use Verdict::{Allow, Forbidden};
        let mut facts = Self {
            deny_first: true,
            blank: text.is_empty(),
            rules: Vec::new(),
        };
        for (decision, dialect, base, extra) in [
            (Forbidden, TextPrefix, config.deny_list, env.diapason_commands_deny_list),
            (Forbidden, Regex, config.deny_regex, env.diapason_commands_deny_regex),
            (Forbidden, Glob, config.deny_glob, env.diapason_commands_deny_glob),
            (Allow, TextPrefix, config.allow_list, env.diapason_commands_allow_list),
            (Allow, Regex, config.allow_regex, env.diapason_commands_allow_regex),
            (Allow, Glob, config.allow_glob, env.diapason_commands_allow_glob),
        ] {
            let configured = base.iter().enumerate().map(|(n, s)| (Origin::Config, n, s.as_str()));
            let appended = extra.split(',').enumerate().map(|(n, s)| (Origin::Environment, n, s));
            for (origin, index, raw) in configured.chain(appended) {
                let pattern = raw.trim();
                if pattern.is_empty() {
                    continue;
                }
                let id = Identity { origin, dialect, index, decision, segment: None };
                facts.push(id, match_text(dialect, pattern, text))?;
            }
        }
        Some(facts)
    }
}

fn match_text(dialect: Dialect, pattern: &str, text: &str) -> Option<bool> {
    match dialect {
        Dialect::TextPrefix => Some(text.starts_with(pattern)),
        _ => compile(dialect, pattern).map(|re| re.is_match(text)),
    }
}

fn compile(dialect: Dialect, pattern: &str) -> Option<Regex> {
    match dialect {
        Dialect::Regex => Regex::new(pattern).ok(),
        Dialect::Glob => {
            let body = regex::escape(pattern).replace(r"\*", ".*").replace(r"\?", ".");
            Regex::new(&format!("^{body}$")).ok()
        }
        Dialect::TextPrefix | Dialect::TokenPrefix => None,
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    decision: Verdict,
    selected: i32,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Report {
    schema_version: u8,
    expected: Verdict,
    observed: Verdict,
    agrees: bool,
    matched: Option<Identity>,
    malformed: Vec<Identity>,
}

pub(super) fn compare(reader: impl Read, writer: impl Write) -> Option<()> {
    let mut bytes = Vec::new();
    if reader.take(INPUT_LIMIT + 1).read_to_end(&mut bytes).ok()? as u64 > INPUT_LIMIT {
        return None;
    }
    let Request { schema_version, expected, command } = serde_json::from_slice(&bytes).ok()?;
    if schema_version != 1 {
        return None;
    }
    let facts = Facts::import(command)?;
    let mut engine = regorus::Engine::new();
    engine.set_rego_v0(false);
    engine.set_strict_builtin_errors(true);
    let _package = engine
        .add_policy("legacy.rego".into(), include_str!("legacy.rego").into())
        .ok()?;
    engine.set_input_json(&serde_json::to_string(&facts).ok()?).ok()?;
    let value = engine.eval_rule("data.diapason.legacy.result".into()).ok()?;
    let Selection { decision, selected } = serde_json::from_str(&value.to_string()).ok()?;
    let mut matched = None;
    let mut malformed = Vec::new();
    for (index, fact) in facts.rules.into_iter().enumerate() {
        if i32::try_from(index).ok()? == selected {
            if !fact.matched || fact.id.decision != decision {
                return None;
            }
            matched = Some(fact.id);
        } else if fact.malformed {
            malformed.push(fact.id);
        }
    }
    if matched.is_none() && selected != -1 {
        return None;
    }
    let report = Report {
        schema_version,
        expected,
        observed: decision,
        agrees: expected == decision,
        matched,
        malformed,
    };
    serde_json::to_writer(writer, &report).ok()
}
