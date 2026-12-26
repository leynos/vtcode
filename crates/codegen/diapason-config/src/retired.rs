//! Presentation settings that the headless runtime no longer reads.
//!
//! Existing files that contain them must keep loading. Startup names the ones it
//! finds, and writers leave them as the user wrote them.

use toml_edit::{DocumentMut, Item, Table, TableLike, TomlError};

/// Dotted paths of the retired presentation settings.
pub const RETIRED_SETTINGS: &[&str] = &[
    "agent.prompt_suggestions",
    "agent.theme",
    "tui.alternate_screen",
    "tui.animations",
    "tui.show_tooltips",
    "ui.fullscreen",
    "ui.key_bindings.open_transcript_review",
    "ui.keybindings.open_transcript_review",
    "ui.status_line",
    "ui.transcript_review",
    "ui.vim_mode",
];

/// Return the retired settings present in a configuration, without their values.
pub fn retired_settings_in(config: &toml::Value) -> Vec<&'static str> {
    RETIRED_SETTINGS
        .iter()
        .copied()
        .filter(|path| path.split('.').try_fold(config, |value, key| value.get(key)).is_some())
        .collect()
}

/// Keep retired settings in a rewritten file exactly as the existing one has them.
///
/// A setting the user wrote is carried over. A setting the user did not write is
/// not introduced by serializing the typed configuration.
///
/// # Errors
///
/// Fails when either document is not valid TOML.
pub fn keep_retired_settings_as_written(existing: Option<&str>, serialized: &str) -> Result<String, TomlError> {
    let existing = existing.map(str::parse::<DocumentMut>).transpose()?;
    let mut rewritten: DocumentMut = serialized.parse()?;
    for path in RETIRED_SETTINGS {
        let keys: Vec<&str> = path.split('.').collect();
        let Some((leaf, parents)) = keys.split_last() else {
            continue;
        };
        match existing
            .as_ref()
            .and_then(|document| item_at(document.as_table(), parents, leaf))
        {
            Some(item) => insert_at(rewritten.as_table_mut(), parents, leaf, item.clone()),
            None => remove_at(rewritten.as_table_mut(), parents, leaf),
        }
    }
    Ok(rewritten.to_string())
}

/// Put back the retired settings that merging a save into the existing document dropped.
///
/// A merge replaces or removes an inline table as one value, taking the retired
/// keys inside it. `agent.theme` is left to the merge because it is still a
/// typed field, so a save may legitimately reset it.
pub(crate) fn restore_dropped_retired_settings(existing: &DocumentMut, merged: &mut DocumentMut) {
    for path in RETIRED_SETTINGS.iter().filter(|path| **path != "agent.theme") {
        let keys: Vec<&str> = path.split('.').collect();
        let Some((leaf, parents)) = keys.split_last() else {
            continue;
        };
        if let Some(item) = item_at(existing.as_table(), parents, leaf)
            && item_at(merged.as_table(), parents, leaf).is_none()
        {
            insert_at(merged.as_table_mut(), parents, leaf, item.clone());
        }
    }
}

fn item_at<'a>(table: &'a dyn TableLike, parents: &[&str], leaf: &str) -> Option<&'a Item> {
    match parents.split_first() {
        Some((first, rest)) => item_at(table.get(first)?.as_table_like()?, rest, leaf),
        None => table.get(leaf),
    }
}

fn insert_at(table: &mut dyn TableLike, parents: &[&str], leaf: &str, item: Item) {
    match parents.split_first() {
        Some((first, rest)) => {
            let child = table.entry(first).or_insert_with(|| Item::Table(Table::new()));
            if let Some(child) = child.as_table_like_mut() {
                insert_at(child, rest, leaf, item);
            }
        }
        None => {
            table.insert(leaf, item);
        }
    }
}

fn remove_at(table: &mut dyn TableLike, parents: &[&str], leaf: &str) {
    match parents.split_first() {
        Some((first, rest)) => {
            if let Some(child) = table.get_mut(first).and_then(Item::as_table_like_mut) {
                remove_at(child, rest, leaf);
            }
        }
        None => {
            table.remove(leaf);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{RETIRED_SETTINGS, keep_retired_settings_as_written, retired_settings_in};

    /// A file that uses every retired setting with a recognizable value.
    const EVERY_RETIRED_SETTING: &str = r#"
[agent]
theme = "private-marker"

[agent.prompt_suggestions]
model = "private-marker"

[tui]
alternate_screen = "never"
animations = false
show_tooltips = false

[ui]
vim_mode = true

[ui.fullscreen]
scroll_speed = 7

[ui.key_bindings]
open_transcript_review = ["private-marker"]

[ui.keybindings]
open_transcript_review = ["private-marker"]

[ui.status_line]
command = "private-marker"

[ui.transcript_review]
show_hints = false
"#;

    #[test]
    fn every_retired_setting_is_reported_by_path() {
        let config = toml::from_str(EVERY_RETIRED_SETTING).expect("fixture parses");

        assert_eq!(retired_settings_in(&config), RETIRED_SETTINGS);
    }

    #[test]
    fn the_generated_configuration_uses_no_retired_setting() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("config.toml");
        crate::loader::DiapasonConfig::create_sample_config(&path).expect("sample config");
        let content = std::fs::read_to_string(&path).expect("read sample config");

        assert!(retired_settings_in(&toml::from_str(&content).expect("sample parses")).is_empty());
    }

    #[test]
    fn retained_settings_are_not_reported() {
        let config =
            toml::from_str("[tui]\nnotifications = true\n[ui]\ntool_output_mode = \"full\"").expect("fixture parses");

        assert!(retired_settings_in(&config).is_empty());
    }

    #[test]
    fn a_rewrite_keeps_what_the_user_wrote() {
        let rewritten = keep_retired_settings_as_written(Some(EVERY_RETIRED_SETTING), "").expect("rewrite succeeds");

        let config = toml::from_str(&rewritten).expect("rewrite parses");
        assert_eq!(retired_settings_in(&config), RETIRED_SETTINGS);
    }

    #[test]
    fn a_rewrite_does_not_introduce_a_retired_setting() {
        let serialized = "[agent]\ntheme = \"default\"\nprovider = \"openai\"";

        let rewritten = keep_retired_settings_as_written(None, serialized).expect("rewrite succeeds");

        assert_eq!(rewritten.trim(), "[agent]\nprovider = \"openai\"");
    }
}
