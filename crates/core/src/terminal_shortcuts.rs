//! "Shortcuts in terminal": whether a focused terminal keeps every app
//! shortcut from its shell (Terminal first, the default), as in any other
//! terminal, or the app's shortcuts win there (App first) except the chords
//! a shell or a TUI program relies on. The person's choice in
//! Configuration › Keyboard, saved in the app's `settings.json`
//! ([`SETTINGS_KEY`]).

use serde_json::Value;

/// Key of the app's `settings.json`.
pub const SETTINGS_KEY: &str = "terminalShortcutPolicy";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Policy {
    /// The shell of a focused terminal gets every app shortcut.
    #[default]
    TerminalFirst,
    /// The app's shortcuts run in a focused terminal, except
    /// [`TERMINAL_KEEPS`].
    AppFirst,
}

impl Policy {
    pub const ALL: [Policy; 2] = [Policy::TerminalFirst, Policy::AppFirst];

    /// What the settings file calls it.
    pub fn id(self) -> &'static str {
        match self {
            Policy::TerminalFirst => "terminal-first",
            Policy::AppFirst => "app-first",
        }
    }

    /// Terminal first unless the file says `"app-first"`.
    pub fn from_json(value: &Value) -> Self {
        match value.as_str() {
            Some("app-first") => Policy::AppFirst,
            _ => Policy::TerminalFirst,
        }
    }

    pub fn to_json(self) -> Value {
        Value::from(self.id())
    }
}

/// Global chords off macOS that a terminal receives even with App first:
/// control keys a shell or vim needs (Ctrl+W deletes a word, Ctrl+[ is
/// Escape). Ctrl+2…8 are terminal control codes and Ctrl+6 is Vim's alternate
/// buffer, so the tab chords stay with the shell; Alt+1…9 are a shell's digit
/// argument (readline, Emacs), so the workspace N chords stay with it too.
pub const TERMINAL_KEEPS: [&str; 26] = [
    "ctrl-t", "ctrl-w", "ctrl-b", "ctrl-k", "ctrl-o", "ctrl-q", "ctrl-[", "ctrl-]", "ctrl-1",
    "ctrl-2", "ctrl-3", "ctrl-4", "ctrl-5", "ctrl-6", "ctrl-7", "ctrl-8", "ctrl-9", "alt-1",
    "alt-2", "alt-3", "alt-4", "alt-5", "alt-6", "alt-7", "alt-8", "alt-9",
];

/// Whether a terminal covers an app binding with `keys` (as the keymap
/// spells them) under `policy`: always a binding that starts with the
/// leader prefix (`leader`), so the leader never starts in a terminal;
/// with Terminal first always; with App first only off macOS, and only a
/// chord of [`TERMINAL_KEEPS`] (the app's chords there are ⌘ chords, which
/// no shell or TUI uses, so on macOS nothing else is covered). The keys are
/// the bound ones: on Linux with the command key Super, a chord written with
/// Ctrl moved to Super and is no longer listed.
pub fn covers(keys: &str, policy: Policy, macos: bool, leader: Option<&str>) -> bool {
    let mut strokes = keys.split_whitespace();
    let first = strokes.next().unwrap_or(keys);
    if leader.is_some_and(|prefix| crate::keymap::same_keys(first, prefix)) {
        return true;
    }
    match policy {
        Policy::TerminalFirst => true,
        Policy::AppFirst => {
            !macos
                && keys
                    .split_whitespace()
                    .any(|key| TERMINAL_KEEPS.contains(&key))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_setting_defaults_to_terminal_first_and_round_trips() {
        assert_eq!(Policy::default(), Policy::TerminalFirst);
        for policy in Policy::ALL {
            assert_eq!(Policy::from_json(&policy.to_json()), policy, "{policy:?}");
        }
        for odd in [
            Value::Null,
            json!({}),
            json!(true),
            json!("terminal"),
            json!("TerminalFirst"),
        ] {
            assert_eq!(Policy::from_json(&odd), Policy::TerminalFirst, "{odd}");
        }
        assert_eq!(SETTINGS_KEY, "terminalShortcutPolicy");
        assert_eq!(Policy::AppFirst.to_json(), json!("app-first"));
        assert_eq!(Policy::TerminalFirst.to_json(), json!("terminal-first"));
    }

    #[test]
    fn terminal_first_covers_every_binding() {
        for keys in ["cmd-shift-t", "ctrl-k", "alt-1", "ctrl-space h"] {
            for macos in [true, false] {
                assert!(covers(keys, Policy::TerminalFirst, macos, None), "{keys}");
            }
        }
    }

    /// Off macOS only the TUI-conflict chords stay covered; on macOS the
    /// app's chords are ⌘ chords and nothing is.
    #[test]
    fn app_first_covers_only_the_listed_chords_off_macos() {
        for keys in TERMINAL_KEEPS {
            assert!(covers(keys, Policy::AppFirst, false, None), "{keys}");
            assert!(!covers(keys, Policy::AppFirst, true, None), "{keys}");
        }
        for keys in [
            "cmd-shift-t",
            "ctrl-shift-t",
            "ctrl-shift-w",
            "super-k",
            "cmd-k",
        ] {
            for macos in [true, false] {
                assert!(!covers(keys, Policy::AppFirst, macos, None), "{keys}");
            }
        }
        // A sequence is covered when one of its keystrokes is a listed chord.
        assert!(covers("ctrl-k x", Policy::AppFirst, false, None));
    }

    /// The leader never starts in a terminal: a binding whose first keystroke
    /// is the leader prefix is covered with either policy and on every
    /// system; a later keystroke that equals the prefix does not count.
    #[test]
    fn a_leader_sequence_is_always_covered() {
        for policy in Policy::ALL {
            for macos in [true, false] {
                for keys in ["ctrl-space h", "ctrl-space ctrl-space"] {
                    assert!(covers(keys, policy, macos, Some("ctrl-space")), "{keys}");
                }
                // Under App first the same chords are not covered.
                assert!(!covers(
                    "cmd-shift-t",
                    Policy::AppFirst,
                    macos,
                    Some("ctrl-space")
                ));
                assert!(!covers(
                    "cmd-shift-t ctrl-space",
                    Policy::AppFirst,
                    macos,
                    Some("ctrl-space")
                ));
            }
        }
        // No leader ("leader": null): nothing changes.
        assert!(!covers("ctrl-space h", Policy::AppFirst, true, None));
    }
}
