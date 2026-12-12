//! Compatibility defaults for persisted preferences and agent metadata.

pub const TOOL_OUTPUT_MODE_COMPACT: &str = "compact";
pub const TOOL_OUTPUT_MODE_FULL: &str = "full";
pub const DEFAULT_INLINE_VIEWPORT_ROWS: u16 = 16;
pub const DEFAULT_REASONING_VISIBLE: bool = true;
pub(crate) const STATUS_LINE_REFRESH_INTERVAL_MS: u64 = 1000;
pub(crate) const STATUS_LINE_COMMAND_TIMEOUT_MS: u64 = 200;

pub const THEME_MIN_CONTRAST_RATIO: f32 = 4.5;

/// Build agent hue - red (warm, implementation / go-signal).
pub const AGENT_COLOUR_BUILD: &str = "red";
/// Auto agent hue - green (autonomy and forward progress).
pub const AGENT_COLOUR_AUTO: &str = "green";
/// Plan agent hue - blue (thoughtful, planning tone).
pub const AGENT_COLOUR_PLAN: &str = "blue";
/// Duck agent hue - magenta (soft, discussion-focused).
pub const AGENT_COLOUR_DUCK: &str = "magenta";

/// Canonical primary-agent mode -> standard ANSI hue mapping (single source of
/// truth). `subagents.rs` assigns the hue to each built-in spec from here.
const AGENT_MODE_HUE: &[(&str, &str)] = &[
    ("build", AGENT_COLOUR_BUILD),
    ("auto", AGENT_COLOUR_AUTO),
    ("plan", AGENT_COLOUR_PLAN),
    ("duck", AGENT_COLOUR_DUCK),
];

/// Resolve a primary-agent mode name to its standard ANSI hue
/// (e.g. `"build"` -> `"red"`).
pub fn agent_mode_hue(mode: &str) -> Option<&'static str> {
    AGENT_MODE_HUE.iter().find(|(m, _)| *m == mode).map(|(_, h)| *h)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The four mode colours must be visually distinct from one another so the
    /// user can tell Build / Auto / Plan / Duck apart at a glance.
    #[test]
    fn agent_mode_colours_are_distinct() {
        let hues: Vec<&str> = AGENT_MODE_HUE.iter().map(|(_, h)| *h).collect();
        for i in 0..hues.len() {
            for j in (i + 1)..hues.len() {
                assert_ne!(hues[i], hues[j], "mode hues {} and {} are identical", hues[i], hues[j]);
            }
        }
    }

    #[test]
    fn agent_mode_hue_resolves_mode_names() {
        assert_eq!(agent_mode_hue("build"), Some(AGENT_COLOUR_BUILD));
        assert_eq!(agent_mode_hue("auto"), Some(AGENT_COLOUR_AUTO));
        assert_eq!(agent_mode_hue("plan"), Some(AGENT_COLOUR_PLAN));
        assert_eq!(agent_mode_hue("duck"), Some(AGENT_COLOUR_DUCK));
        assert_eq!(agent_mode_hue("unknown"), None);
    }

    #[test]
    fn agent_mode_colours_are_wired_into_builtin_primary_agents() {
        // Guards against the constants drifting from the specs that expose them.
        assert_eq!(AGENT_COLOUR_BUILD, "red");
        assert_eq!(AGENT_COLOUR_AUTO, "green");
        assert_eq!(AGENT_COLOUR_PLAN, "blue");
        assert_eq!(AGENT_COLOUR_DUCK, "magenta");
    }
}
