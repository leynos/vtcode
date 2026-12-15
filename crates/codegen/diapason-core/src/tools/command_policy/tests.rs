//! Configured command-policy evaluation and denial diagnostics.

use super::*;
use crate::config::CommandsConfig;
use proptest::prelude::*;

fn isolated_glob_evaluator(pattern: &str) -> CommandPolicyEvaluator {
    let mut config = CommandsConfig::default();
    config.allow_list.clear();
    config.allow_regex.clear();
    config.allow_glob = vec![pattern.to_string()];
    config.deny_list.clear();
    config.deny_regex.clear();
    config.deny_glob.clear();
    CommandPolicyEvaluator::from_config(&config)
}

proptest! {
    #[test]
    fn shipped_system_denials_survive_static_wrappers(
        assignments in prop::collection::vec("[A-Z][A-Z0-9]{0,5}=[a-z0-9]{0,8}", 0..3),
        launcher in prop_oneof![Just(""), Just("env"), Just("nohup"), Just("command"), Just("exec"), Just("time"), Just("nice")],
        target in prop_oneof![Just("shutdown now"), Just("reboot"), Just("halt"), Just("poweroff"), Just("mkfs.ext4 /dev/sda"), Just("dd of=/dev/sda if=/dev/zero")],
        qualified in any::<bool>(),
        chained in any::<bool>(),
    ) {
        let mut words = assignments;
        if !launcher.is_empty() {
            words.push(launcher.to_string());
        }
        words.push(if qualified { format!("/sbin/{target}") } else { target.to_string() });
        let command = words.join(" ");
        let command = if chained { format!("echo ready && {command}") } else { command };
        let decision = CommandPolicyEvaluator::from_config(&CommandsConfig::default()).decision_text(&command);
        prop_assert!(matches!(&decision, CommandPolicyDecision::DeniedByRule { .. }), "{command}: {decision:?}");
    }

    #[test]
    fn unmatched_command_is_allowed_and_deny_wins_over_allow(
        suffix in "[a-z]{1,16}",
    ) {
        let config = CommandsConfig {
            allow_list: vec!["blocked".into(), "known".into()],
            deny_list: vec!["blocked".into()],
            allow_regex: vec![], allow_glob: vec![], deny_regex: vec![], deny_glob: vec![],
            ..CommandsConfig::default()
        };
        let evaluator = CommandPolicyEvaluator::from_config(&config);
        prop_assert_eq!(evaluator.decision_text(&format!("harmless_{suffix}")), CommandPolicyDecision::AllowedWithoutAllowRuleMatch);
        prop_assert!(matches!(evaluator.decision_text(&format!("blocked {suffix}")), CommandPolicyDecision::DeniedByRule { .. }), "expected explicit denial");
    }

    #[test]
    fn glob_literals_and_wildcards_keep_their_width(
        literal in "[a-z][a-z0-9]{0,12}",
        character in "[a-z0-9]",
    ) {
        // A bare generated word can be incomplete shell syntax (for example, if).
        let literal = format!("probe-{literal}");
        let literal_match = isolated_glob_evaluator(&literal).decision_text(&literal);
        prop_assert!(matches!(literal_match, CommandPolicyDecision::AllowedByRule { rule: CommandPolicyRule::AllowGlob, .. }), "expected a glob allow rule");
        let any_match = isolated_glob_evaluator("*").decision_text(&literal);
        prop_assert!(matches!(any_match, CommandPolicyDecision::AllowedByRule { rule: CommandPolicyRule::AllowGlob, .. }), "expected a glob allow rule");
        let one = isolated_glob_evaluator("a?b");
        prop_assert!(matches!(one.decision_text(&format!("a{character}b")), CommandPolicyDecision::AllowedByRule { rule: CommandPolicyRule::AllowGlob, .. }), "expected a glob allow rule");
        prop_assert_eq!(one.decision_text("ab"), CommandPolicyDecision::AllowedWithoutAllowRuleMatch);
        prop_assert_eq!(one.decision_text("a00b"), CommandPolicyDecision::AllowedWithoutAllowRuleMatch);
    }
}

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

#[rstest::rstest]
#[case("gh --version; bash -c 'gh pr merge fixture-pr'")]
#[case(r#"'bash' -lc "'gh' alias list""#)]
#[case(r#"env -i sh -c 'gh extension list'"#)]
#[case(r#"printf '%s' "$(gh api fixture)" "#)]
#[case(r#"printf '%s' "$(sh -c 'gh synthetic-alias')""#)]
#[case("gh.exe pr merge fixture-pr")]
#[case("./bin/gh.exe pr merge fixture-pr")]
#[case("gh --version; timeout 5 gh pr merge fixture-pr")]
#[case("timeout -- 5s env GH_HOST=example.org ./gh.exe alias list")]
fn nested_gh_operations_need_their_own_allow_rule(#[case] source: &str) {
    let evaluator = CommandPolicyEvaluator::from_config(&CommandsConfig::default());
    assert_eq!(evaluator.decision_text(source), CommandPolicyDecision::DeniedUnmatchedGitHubCli);
}

#[rstest::rstest]
#[case("gh.exe --version")]
#[case("./bin/gh.exe --version")]
#[case("timeout 5 ./gh.exe --version")]
fn gh_version_aliases_respect_explicit_denials(#[case] source: &str) {
    let mut config = CommandsConfig::default();
    assert!(CommandPolicyEvaluator::from_config(&config).allows_text(source));
    config.deny_list.push("gh --version".into());
    let evaluator = CommandPolicyEvaluator::from_config(&config);
    assert_eq!(
        evaluator.decision_text(source).denied_by_rule(),
        Some((CommandPolicyRule::DenyList, "gh --version"))
    );
}

#[test]
fn nested_gh_operations_apply_independent_allow_and_deny_rules() {
    let mut config = CommandsConfig::default();
    config.allow_list.push("gh api fixture".to_string());
    let source = r#"sh -ec 'bash -c "gh api fixture"'"#;
    assert!(CommandPolicyEvaluator::from_config(&config).allows_text(source));

    config.deny_list.push("gh api fixture".to_string());
    let evaluator = CommandPolicyEvaluator::from_config(&config);
    for decision in [
        evaluator.decision_text(source),
        evaluator.decision(&["sh".into(), "-c".into(), "bash -c 'gh api fixture'".into()]),
    ] {
        assert_eq!(decision.denied_by_rule(), Some((CommandPolicyRule::DenyList, "gh api fixture")));
    }
}

#[rstest::rstest]
#[case(r#"sh -c "$SCRIPT""#)]
#[case(r#"bash -c "$(printf '%s' 'gh extension list')""#)]
#[case("bash -c")]
#[case("bash fixture.sh")]
#[case(r#"env -S 'sh -c echo'"#)]
#[case(r#""$PROGRAM" --version"#)]
#[case("timeout -k 1 5 gh version")]
#[case("timeout $DURATION gh version")]
fn ambiguous_shell_input_is_denied(#[case] source: &str) {
    let evaluator = CommandPolicyEvaluator::from_config(&CommandsConfig::default());
    assert_eq!(evaluator.decision_text(source), CommandPolicyDecision::DeniedUnparseableCommand);
}

#[test]
fn nested_static_shell_sources_have_a_depth_limit() {
    let evaluator = CommandPolicyEvaluator::from_config(&CommandsConfig::default());
    let mut source = "gh --version".to_owned();
    for _ in 0..8 {
        source = shell_words::join(["bash", "-c", &source]);
    }
    assert!(evaluator.allows_text(&source));
    let too_deep = shell_words::join(["bash", "-c", &source]);
    assert_eq!(evaluator.decision_text(&too_deep), CommandPolicyDecision::DeniedUnparseableCommand);
}

#[rstest::rstest]
#[case(r#"'gh' '--version'; sh -c 'gh version'"#)]
#[case(r#"printf '%s' "$(sh -c 'gh --version')""#)]
#[case(r#"printf '%s' 'bash -c "gh api fixture"'"#)]
fn static_version_queries_and_literal_shell_lookalikes_are_allowed(#[case] source: &str) {
    let evaluator = CommandPolicyEvaluator::from_config(&CommandsConfig::default());
    assert!(evaluator.allows_text(source), "{source}");
}

/// Harmless GitHub CLI queries remain available while credential and mutating
/// operations match default deny rules, including path-qualified forms.
#[test]
fn default_policy_allows_gh_invocations_only_for_version_queries() {
    let config = CommandsConfig::default();
    let evaluator = CommandPolicyEvaluator::from_config(&config);

    for command in [
        "gh --version",
        "gh version",
        "gh --version && echo ok",
        "gh --version; echo ok",
        "gh --version | cat",
        "bash -lc 'gh --version'",
        "/usr/bin/gh --version",
    ] {
        assert!(evaluator.allows_text(command), "expected allowance: {command}");
    }
    for command in [
        "gh",
        "gh api repos/owner/repo",
        "gh auth status",
        "gh alias list",
        "gh extension list",
        "gh --version $(echo ok)",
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

    assert_eq!(evaluator.decision_text("example-tool status"), CommandPolicyDecision::AllowedWithoutAllowRules);
    assert_eq!(evaluator.decision_text("gh api repos/owner/repo"), CommandPolicyDecision::DeniedUnmatchedGitHubCli);
}

#[test]
fn denial_message_names_program_and_category_without_arguments() {
    let evaluator = CommandPolicyEvaluator::from_config(&CommandsConfig::default());

    let denied_gh = evaluator.decision_text("gh api private-example");
    let diagnostic = denied_gh.denial_message("gh").expect("missing operation rule");
    assert!(diagnostic.contains("explicit [commands] allow rule"));
    assert!(!diagnostic.contains("private-example"));
    let allowed = evaluator.decision(&["gh".to_string(), "--version".to_string()]);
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

#[test]
fn malformed_shell_source_is_explicitly_denied_without_skipping_raw_rules() {
    let malformed = "gh --version 'unterminated";
    let evaluator = CommandPolicyEvaluator::from_config(&CommandsConfig::default());
    let decision = evaluator.decision_text(malformed);
    assert_eq!(decision, CommandPolicyDecision::DeniedUnparseableCommand);
    let message = decision.denial_message("gh").expect("parse denial has a diagnostic");
    assert!(message.contains("syntax could not be evaluated"));
    assert!(!message.contains("unterminated"), "diagnostic must not expose command arguments");

    let mut config = CommandsConfig::default();
    config.deny_list.push("gh --version".into());
    let evaluator = CommandPolicyEvaluator::from_config(&config);
    assert!(matches!(evaluator.decision_text(malformed), CommandPolicyDecision::DeniedByRule { .. }));
}

#[test]
fn structured_policy_queries_do_not_mutate_permission_cache_or_resolve_programs() {
    let evaluator = CommandPolicyEvaluator::from_config(&CommandsConfig::default());
    let command = "gh --version";
    assert_eq!(evaluator.resolver.lock().expect("resolver").cache_stats(), (0, 0));
    assert_eq!(evaluator.cache.lock().expect("cache").get(command), None);
    assert!(evaluator.decision_text(command).is_allowed());
    assert!(evaluator.decision(&["gh".into(), "--version".into()]).is_allowed());
    assert_eq!(evaluator.resolver.lock().expect("resolver").cache_stats(), (0, 0));
    assert_eq!(evaluator.cache.lock().expect("cache").get(command), None);
}

#[rstest::rstest]
#[case("cat <<'EOF'\nexample\nEOF")]
#[case("pwd\ncat <<'EOF'\nexample\nEOF")]
fn heredoc_policy_checks_source_and_literal_words_separately(#[case] source: &str) {
    let evaluator = CommandPolicyEvaluator::from_config(&CommandsConfig::default());
    let words = shell_words::split(source).expect("test input");
    assert!(evaluator.decision_text(source).is_allowed(), "valid shell source");
    assert!(evaluator.decision(&words).is_allowed(), "literal argv");
    assert!(!evaluator.decision_text("cat <<'EOF'\nexample").is_allowed(), "missing terminator");
}

#[rstest::rstest]
#[case("gh pr merge 123")]
#[case("gh api user")]
#[case("gh alias list")]
#[case("gh extension list")]
#[case("gh project-alias")]
fn gh_operations_require_independent_rules(#[case] operation: &str) {
    let mut config = CommandsConfig::default();
    let default_policy = CommandPolicyEvaluator::from_config(&config);
    for source in [operation.to_string(), format!("gh --version && {operation}")] {
        assert_eq!(default_policy.decision_text(&source), CommandPolicyDecision::DeniedUnmatchedGitHubCli);
    }
    config.allow_list.push(operation.to_string());
    assert!(CommandPolicyEvaluator::from_config(&config).allows_text(operation));
}

#[rstest::rstest]
fn incomplete_shell_keyword_cannot_be_granted_by_a_glob() {
    assert_eq!(isolated_glob_evaluator("if").decision_text("if"), CommandPolicyDecision::DeniedUnparseableCommand);
}
