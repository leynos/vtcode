//! Replay pure legacy policy decisions without resolving or launching a command.
//! These are migration expectations, never permission grants.
#![allow(clippy::expect_used, reason = "a malformed embedded test case must fail")]
use anyhow::Result;
use diapason_core::{
    config::CommandsConfig,
    exec_policy::{Decision, Policy, RuleMatch},
    tools::{command_policy::CommandPolicyEvaluator, tool_intent::is_readonly_command_session_command},
};
use diapason_safety::command_safety::{
    command_might_be_dangerous,
    shell_parser::{parse_shell_commands, parse_shell_commands_tree_sitter},
};
use rstest::rstest;
use serde_json::{Value, json};

const SOURCES: [&str; 6] = [
    "DIAPASON_COMMANDS_ALLOW_LIST",
    "DIAPASON_COMMANDS_DENY_LIST",
    "DIAPASON_COMMANDS_ALLOW_REGEX",
    "DIAPASON_COMMANDS_DENY_REGEX",
    "DIAPASON_COMMANDS_ALLOW_GLOB",
    "DIAPASON_COMMANDS_DENY_GLOB",
];

fn evaluator(settings: Value, env: Option<(&str, &str)>) -> Result<CommandPolicyEvaluator> {
    let config: CommandsConfig = serde_json::from_value(settings)?;
    let guard = diapason_commons::env_lock::lock();
    let previous = SOURCES.map(std::env::var_os);
    for name in SOURCES {
        guard.remove_var(name);
    }
    if let Some((name, value)) = env {
        guard.set_var(name, value);
    }
    let policy = CommandPolicyEvaluator::from_config(&config);
    for (name, value) in SOURCES.into_iter().zip(previous) {
        guard.restore_var(name, value);
    }
    Ok(policy)
}

#[rstest]
fn shared_migration_cases() -> Result<()> {
    for line in include_str!("../../diapason-policy/tests/fixtures/migration.jsonl").lines() {
        let case: Value = serde_json::from_str(line)?;
        let cmd = &case["command"];
        let decision = match cmd["family"].as_str() {
            Some("inventory") => {
                let env = cmd["environment"].as_object().expect("explicit snapshot");
                assert!(env.len() <= 1);
                let extra = env
                    .iter()
                    .next()
                    .map(|(key, value)| (key.as_str(), value.as_str().expect("pattern list")));
                let policy = evaluator(cmd["config"].clone(), extra)?;
                if policy.allows_text(cmd["text"].as_str().expect("command text")) {
                    Decision::Allow
                } else {
                    Decision::Forbidden
                }
            }
            Some("agent") => {
                let mut checker = diapason_core::tools::registry::ShellPolicyChecker::new();
                let regexes: Vec<String> = serde_json::from_value(cmd["deny_regex"].clone())?;
                let globs: Vec<String> = serde_json::from_value(cmd["deny_glob"].clone())?;
                if checker
                    .check_command(cmd["text"].as_str().expect("raw text"), "fixture", &regexes, &globs)
                    .is_ok()
                {
                    Decision::Allow
                } else {
                    Decision::Forbidden
                }
            }
            Some("argv") => {
                let mut policy = Policy::empty();
                for rule in cmd["rules"].as_array().expect("ordered rules") {
                    let words: Vec<String> = serde_json::from_value(rule["pattern"].clone())?;
                    policy.add_prefix_rule(&words, serde_json::from_value(rule["decision"].clone())?)?;
                }
                let words: Vec<String> = serde_json::from_value(cmd["words"].clone())?;
                match policy.check(&words) {
                    RuleMatch::HeuristicsRuleMatch { decision } | RuleMatch::PrefixRuleMatch { decision, .. } => {
                        decision
                    }
                }
            }
            _ => anyhow::bail!("unknown family"),
        };
        assert_eq!(json!(decision), case["expected"], "{line}");
    }
    Ok(())
}

#[rstest]
#[case("DIAPASON_COMMANDS_ALLOW_LIST", " other, , sample ", true)]
#[case("DIAPASON_COMMANDS_ALLOW_REGEX", "^other$, ^sam", true)]
#[case("DIAPASON_COMMANDS_ALLOW_GLOB", "other, sam?le", true)]
#[case("DIAPASON_COMMANDS_DENY_LIST", " other, , sample ", false)]
#[case("DIAPASON_COMMANDS_DENY_REGEX", "^other$, ^sam", false)]
#[case("DIAPASON_COMMANDS_DENY_GLOB", "other, sam?le", false)]
fn environment_sources(#[case] name: &str, #[case] patterns: &str, #[case] allow: bool) -> Result<()> {
    let mut entries = vec!["base"];
    if !allow {
        entries.push("sample");
    }
    let policy = evaluator(json!({"allow_list":entries}), Some((name, patterns)))?;
    assert!(policy.allows_text("base"));
    assert_eq!(policy.allows_text("sample"), allow);
    assert!(!policy.allows_text("unmatched"));
    Ok(())
}

#[rstest]
#[case(Decision::Allow, Decision::Forbidden)]
#[case(Decision::Forbidden, Decision::Allow)]
#[case(Decision::Prompt, Decision::Forbidden)]
fn token_prefix_uses_first_match(#[case] first: Decision, #[case] second: Decision) -> Result<()> {
    let mut policy = Policy::empty();
    policy.add_prefix_rule(&["sample".into()], first)?;
    policy.add_prefix_rule(&["sample".into(), "one".into()], second)?;
    assert!(matches!(policy.check(&["sample".into(), "one".into()]),
        RuleMatch::PrefixRuleMatch { decision, .. } if decision == first));
    for different in ["samplemore", "sample one"] {
        assert_eq!(policy.check(&[different.into()]), RuleMatch::HeuristicsRuleMatch { decision: Decision::Prompt });
    }
    Ok(())
}

#[rstest]
fn inventory_discards_token_boundaries() -> Result<()> {
    let policy = evaluator(json!({"allow_list":["sample one"]}), None)?;
    assert!(policy.allows(&["sample".into(), "one".into()]));
    assert!(policy.allows(&["sample one".into()]));
    assert!(!policy.allows(&[]));
    Ok(())
}

#[rstest]
fn quoted_separator_stays_inside_argument() {
    let words = parse_shell_commands("echo 'one && two' && pwd").expect("literal script");
    assert_eq!(words, [vec!["echo", "'one && two'"], vec!["pwd"]]);
}

#[rstest]
fn parse_failure_has_distinct_consumers() {
    let text = "echo 'unfinished";
    assert!(parse_shell_commands_tree_sitter(text).is_err());
    assert!(parse_shell_commands(text).is_ok());
    assert!(!command_might_be_dangerous(&["bash".into(), "-lc".into(), text.into()]));
    assert!(!is_readonly_command_session_command(&json!({"command":text})));
}

#[rstest]
#[case("one && sample", true)]
#[case("one || sample", true)]
#[case("one ; sample", true)]
#[case("one | sample", false)]
#[case("echo 'one ; sample ; two'", true)]
#[case("  ", false)]
fn checker_segments_are_distinct_from_inventory(#[case] input: &str, #[case] blocked: bool) -> Result<()> {
    use diapason_core::tools::registry::ShellPolicyChecker;

    let mut checker = ShellPolicyChecker::new();
    let deny = ["^sample$".to_string()];
    assert_eq!(checker.check_command(input, "fixture", &deny, &[]).is_err(), blocked);
    assert!(checker.check_command(input, "fixture", &["[".into()], &[]).is_ok());
    assert_eq!(checker.check_command(input, "fixture", &[], &["sam?le".into()]).is_err(), blocked);
    let raw = evaluator(json!({"deny_regex":deny}), None)?;
    assert_eq!(raw.allows_text(input), !input.trim().is_empty());
    Ok(())
}

#[rstest]
#[case("rules.txt", "allow: sample one")]
#[case("rules.toml", "version = 1\n[[rules]]\npattern = 'sample one'\ndecision = 'allow'")]
#[case(
    "rules.json",
    r#"{"version":1,"rules":[{"pattern":"sample one","decision":"allow"}]}"#
)]
fn token_policy_formats(#[case] name: &str, #[case] content: &str) -> Result<()> {
    use diapason_core::exec_policy::PolicyParser;
    let path = std::path::Path::new(name);
    let policy = PolicyParser.load_from_content(content, path)?;
    assert!(matches!(
        policy.check(&["sample".into(), "one".into()]),
        RuleMatch::PrefixRuleMatch { decision: Decision::Allow, .. }
    ));
    assert!(PolicyParser.load_from_content("?", path).is_err());
    Ok(())
}
