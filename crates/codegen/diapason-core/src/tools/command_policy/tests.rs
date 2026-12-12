//! Configured command-policy evaluation and denial diagnostics.

use super::*;
use crate::config::CommandsConfig;

#[test]
fn glob_allows_cargo_commands() {
    let mut config = CommandsConfig::default();
    config.allow_list.clear();
    config.allow_regex.clear();
    config.allow_glob = vec!["cargo *".to_string()];
    let evaluator = CommandPolicyEvaluator::from_config(&config);
    assert!(evaluator.allows_text("cargo fmt"));
    assert!(evaluator.allows(&["cargo".into(), "check".into()]));
}

#[test]
fn glob_supports_question_mark() {
    let mut config = CommandsConfig::default();
    config.allow_list.clear();
    config.allow_regex.clear();
    config.allow_glob = vec!["go test ./pkg/?".to_string()];
    let evaluator = CommandPolicyEvaluator::from_config(&config);
    // `?` matches exactly one character: the one-character package matches the
    // allow glob, while the two-character package falls through to the
    // default allowance and records a different decision.
    assert_eq!(
        evaluator.decision_text("go test ./pkg/a"),
        CommandPolicyDecision::AllowedByRule {
            rule: CommandPolicyRule::AllowGlob,
            pattern: "go test ./pkg/?".to_string(),
        }
    );
    assert_eq!(evaluator.decision_text("go test ./pkg/ab"), CommandPolicyDecision::AllowedWithoutAllowRuleMatch);
}

#[test]
fn glob_allows_node_ecosystem_commands() {
    let mut config = CommandsConfig::default();
    config.allow_list.clear();
    config.allow_regex.clear();
    config.allow_glob = vec!["npm *".to_string(), "bun *".to_string()];
    let evaluator = CommandPolicyEvaluator::from_config(&config);
    assert!(evaluator.allows_text("npm install"));
    assert!(evaluator.allows_text("npm run build"));
    assert!(evaluator.allows_text("bun install"));
    assert!(evaluator.allows_text("bun run check"));
}

/// The default policy is a deny-list safety net. Workspace-scoped `rm` is
/// allowed, the deny rules still win for recursive and forced removals, and
/// commands that merely share the `rm` prefix are not caught by the rule.
#[test]
fn default_policy_denies_destructive_rm_forms() {
    let config = CommandsConfig::default();
    let evaluator = CommandPolicyEvaluator::from_config(&config);

    assert!(evaluator.allows_text("rm -f scratch/tmp.txt"));
    assert!(evaluator.allows_text("rm scratch/tmp.txt"));
    assert!(evaluator.allows_text("rmdir scratch"));
    assert!(evaluator.allows_text("rmx scratch"));
    assert!(!evaluator.allows_text("rm -rf /"));
    assert!(!evaluator.allows_text("rm --force scratch/tmp.txt"));
    // Recursive and forced removals stay denied in any flag order.
    for command in [
        "rm -r scratch",
        "rm -fr scratch",
        "rm -Rf scratch",
        "rm -f -r scratch",
        "rm --recursive scratch",
    ] {
        assert!(!evaluator.allows_text(command), "expected denial: {command}");
    }
}

/// The default deny regex matches `rm` as a command word, not as the
/// suffix of another command name such as `terraform`.
#[test]
fn default_deny_regex_matches_rm_as_a_word_only() {
    let mut config = CommandsConfig::default();
    config.allow_glob.push("terraform *".to_string());
    let evaluator = CommandPolicyEvaluator::from_config(&config);

    assert!(evaluator.allows_text("terraform -r apply"));
    assert!(!evaluator.allows_text("rm -r scratch"));
    assert!(!evaluator.allows_text("ls && rm -r scratch"));
}

/// Harmless GitHub CLI queries remain available while credential and mutating
/// operations match default deny rules, including path-qualified forms.
#[test]
fn default_policy_allows_gh_invocations() {
    let config = CommandsConfig::default();
    let evaluator = CommandPolicyEvaluator::from_config(&config);

    for command in [
        "gh",
        "gh --version",
        "gh version",
        "gh api repos/owner/repo",
        "gh auth status",
        "gh alias list",
        "gh extension list",
        "gh --version && echo ok",
        "gh --version; echo ok",
        "gh --version | cat",
        "gh --version $(echo ok)",
        "bash -lc 'gh --version'",
        "/usr/bin/gh --version",
    ] {
        assert!(evaluator.allows_text(command), "expected allowance: {command}");
    }
    for command in [
        "gh auth token",
        "gh auth refresh",
        "gh repo delete owner/repo",
        "/usr/bin/gh workflow run ci",
        "env gh secret delete NAME",
        "gh api repos/owner/repo -X DELETE",
        "gh api repos/owner/repo/issues -f title=example",
        "gh api repos/owner/repo/issues -Ftitle=example",
        "gh api repos/owner/repo/issues --field title=example",
        "gh api repos/owner/repo/issues --raw-field=title=example",
        "gh api user --input payload.json",
        "gh --version && gh api user -f name=example",
    ] {
        assert!(!evaluator.allows_text(command), "expected denial: {command}");
    }
}

#[test]
fn default_policy_denies_wrapped_and_chained_system_commands() {
    let evaluator = CommandPolicyEvaluator::from_config(&CommandsConfig::default());
    for command in [
        "/sbin/shutdown now",
        "/sbin/mkfs.ext4 /dev/sda",
        "env reboot",
        "nohup halt",
        "nice -n 5 reboot",
        "FOO=1 poweroff",
        "ls && shutdown",
        "echo hi; reboot",
        "dd of=/dev/sda if=/dev/zero",
    ] {
        assert!(!evaluator.allows_text(command), "expected denial: {command}");
    }
    assert!(evaluator.allows_text("echo shutdown"));
}

#[test]
fn decisions_distinguish_deny_rules_from_default_allowance() {
    let evaluator = CommandPolicyEvaluator::from_config(&CommandsConfig::default());

    assert_eq!(
        evaluator.decision_text("rm -rf /"),
        CommandPolicyDecision::DeniedByRule {
            rule: CommandPolicyRule::DenyList,
            pattern: "rm -rf /".to_string(),
        }
    );
    assert_eq!(
        evaluator.decision_text("curl https://example.com"),
        CommandPolicyDecision::AllowedWithoutAllowRuleMatch
    );
    assert!(evaluator.decision_text("git status").is_allowed());
}

#[test]
fn empty_allow_rules_allow_unmatched_commands() {
    let mut config = CommandsConfig::default();
    config.allow_list.clear();
    config.allow_regex.clear();
    config.allow_glob.clear();
    let evaluator = CommandPolicyEvaluator::from_config(&config);

    assert_eq!(evaluator.decision_text("gh api repos/owner/repo"), CommandPolicyDecision::AllowedWithoutAllowRules);
}

#[test]
fn denial_message_names_program_and_category_without_arguments() {
    let evaluator = CommandPolicyEvaluator::from_config(&CommandsConfig::default());

    let allowed = evaluator.decision(&["gh".to_string(), "auth".to_string(), "status".to_string()]);
    assert!(allowed.denial_message("gh").is_none(), "an allowed command must not produce a denial message");

    let denied = evaluator.decision_text("rm -rf /");
    let message = denied.denial_message("/usr/bin/rm").expect("expected a denial message");
    assert!(message.starts_with("command 'rm' is not permitted by the execution policy"));
    assert!(message.contains("blocked by the [commands] deny_list rule 'rm -rf /'"));
    assert!(message.contains("--dangerously-skip-permissions does not override the command policy"));

    let empty = evaluator.decision(&[]);
    let message = empty.denial_message("").expect("expected a denial message");
    assert!(message.contains("the command is empty"));
}

#[test]
fn allow_list_allows_exact_git_and_cargo_commands() {
    let mut config = CommandsConfig::default();
    // Clear default allow_list to reduce noise
    config.allow_list.clear();
    config.allow_list.push("git".to_string());
    config.allow_list.push("cargo".to_string());
    let evaluator = CommandPolicyEvaluator::from_config(&config);
    assert!(evaluator.allows_text("git"));
    assert!(evaluator.allows_text("cargo"));
    assert!(evaluator.allows(&["git".into()]));
    assert!(evaluator.allows(&["cargo".into()]));
}

#[test]
fn only_exact_gh_version_queries_match_the_shipped_version_rule() {
    let evaluator = CommandPolicyEvaluator::from_config(&CommandsConfig::default());
    for command in [
        "gh --version",
        "gh version",
        "gh --version more",
        "gh alias list",
        "gh extension list",
        "gh api user",
        "gh auth status",
        "gh --version && gh api user",
    ] {
        let explicit = matches!(evaluator.decision_text(command), CommandPolicyDecision::AllowedByRule { .. });
        assert_eq!(explicit, matches!(command, "gh --version" | "gh version"), "{command}");
    }
}
