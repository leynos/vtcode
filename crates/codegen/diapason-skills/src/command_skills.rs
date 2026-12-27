//! Command skills: bundled skills that are also advertised as slash commands.
//!
//! Defines each command's canonical name, aliases and usage text. The skill
//! itself is an ordinary `SKILL.md` installed with the bundled system skills.

use crate::model::{SkillMetadata, SkillScope};

/// Legacy command-skill ID accepted for existing user and persisted references.
pub const LEGACY_ANALYSE_COMMAND_SKILL_ID: &str = "cmd-analyze";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandSkillSpec {
    pub slash_name: &'static str,
    pub skill_name: &'static str,
    pub description: &'static str,
    pub usage: &'static str,
    /// Additional slash names that resolve to this command (the canonical name
    /// stays `slash_name`). Used so legacy commands keep working after a rename.
    aliases: &'static [&'static str],
}

macro_rules! command_spec {
    ($slash:literal, $description:literal, $usage:literal) => {
        CommandSkillSpec {
            slash_name: $slash,
            skill_name: concat!("cmd-", $slash),
            description: $description,
            usage: $usage,
            aliases: &[],
        }
    };
}

const COMMAND_SKILL_SPECS: &[CommandSkillSpec] = &[
    command_spec!(
        "command",
        "Run a terminal command (usage: /command <program> [args...])",
        "/command <program> [args...]"
    ),
    CommandSkillSpec {
        slash_name: "analyse",
        skill_name: "cmd-analyse",
        description: "Perform comprehensive codebase analysis and generate reports (usage: /analyse [full|security|performance])",
        usage: "/analyse [full|security|performance]",
        aliases: &["analyze"],
    },
    command_spec!(
        "review",
        "Review the current diff or selected files (usage: /review [--last-diff|--target <expr>|--file <path>|files...] [--style <style>])",
        "/review [--last-diff|--target <expr>|--file <path>|files...] [--style <style>]"
    ),
];

pub fn command_skill_specs() -> &'static [CommandSkillSpec] {
    COMMAND_SKILL_SPECS
}

pub fn find_command_skill_by_slash_name(name: &str) -> Option<&'static CommandSkillSpec> {
    COMMAND_SKILL_SPECS
        .iter()
        .find(|spec| spec.slash_name == name || spec.aliases.contains(&name))
}

pub fn find_command_skill_by_skill_name(name: &str) -> Option<&'static CommandSkillSpec> {
    COMMAND_SKILL_SPECS.iter().find(|spec| {
        spec.skill_name == name || command_skill_id_alias(name).is_some_and(|alias| spec.skill_name == alias)
    })
}

/// Return the exact compatibility counterpart for the analyse command-skill ID.
pub fn command_skill_id_alias(name: &str) -> Option<&'static str> {
    match name {
        LEGACY_ANALYSE_COMMAND_SKILL_ID => Some("cmd-analyse"),
        "cmd-analyse" => Some(LEGACY_ANALYSE_COMMAND_SKILL_ID),
        _ => None,
    }
}

/// Discovery precedence of a skill scope, lowest first.
///
/// Skill roots are searched repository first, then user, administrator, and
/// bundled system roots. Name and alias lookups cite this rank so a
/// higher-precedence skill wins even when its spelling sorts later.
pub fn skill_scope_rank(scope: SkillScope) -> u8 {
    match scope {
        SkillScope::Repo => 0,
        SkillScope::User => 1,
        SkillScope::Admin => 2,
        SkillScope::System => 3,
    }
}

/// Select the entry whose name matches `name` or its command-skill alias.
///
/// Matching entries are ranked with [`skill_scope_rank`]. The first entry of
/// the minimum rank wins, so callers that preserve discovery order also keep
/// their first-discovered tie-break. Returns `None` when nothing matches.
pub fn select_by_name_or_alias<'a, T>(
    items: &'a [T],
    name: &str,
    name_of: impl Fn(&T) -> &str,
    scope_of: impl Fn(&T) -> SkillScope,
) -> Option<&'a T> {
    let alias = command_skill_id_alias(name);
    items
        .iter()
        .filter(|item| {
            let item_name = name_of(item);
            item_name == name || alias.is_some_and(|alias| item_name == alias)
        })
        .min_by_key(|item| skill_scope_rank(scope_of(item)))
}

fn is_command_skill_name(name: &str) -> bool {
    find_command_skill_by_skill_name(name).is_some()
}

/// Returns whether a skill may be advertised to the model. Skills that disable
/// model invocation and command skills are excluded.
pub fn is_model_catalogue_eligible(skill: &SkillMetadata) -> bool {
    if skill
        .manifest
        .as_ref()
        .and_then(|manifest| manifest.disable_model_invocation)
        .unwrap_or(false)
    {
        return false;
    }

    !is_command_skill_name(&skill.name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn analyse_command_skill_accepts_the_legacy_id_without_entering_the_model_catalogue() {
        for name in ["cmd-analyse", LEGACY_ANALYSE_COMMAND_SKILL_ID] {
            let spec = find_command_skill_by_skill_name(name).expect("analyse command skill");
            assert_eq!(spec.skill_name, "cmd-analyse");

            let skill = SkillMetadata {
                name: name.to_string(),
                description: "Command skill fixture".to_string(),
                short_description: None,
                path: PathBuf::from("/hermetic/skills").join(name),
                scope: SkillScope::User,
                manifest: None,
            };
            assert!(!is_model_catalogue_eligible(&skill), "{name} must remain internal");
        }
    }

    #[test]
    fn only_bundled_command_skills_are_registered() {
        let names: Vec<&str> = command_skill_specs().iter().map(|spec| spec.skill_name).collect();
        assert_eq!(names, ["cmd-command", "cmd-analyse", "cmd-review"]);
        assert!(find_command_skill_by_skill_name("cmd-status").is_none());
    }

    #[test]
    fn an_alias_resolves_to_its_command() {
        let analyse = find_command_skill_by_slash_name("analyse").expect("analyse command");
        assert!(!analyse.aliases.is_empty());
        for alias in analyse.aliases {
            assert_eq!(find_command_skill_by_slash_name(alias), Some(analyse));
        }
    }
}
