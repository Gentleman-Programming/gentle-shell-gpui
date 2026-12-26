//! "Shortcuts in terminal": whether a focused terminal keeps every app
//! shortcut from its shell (Terminal first), as in any other terminal, or
//! the app's shortcuts win there (App first, the default) except the chords
//! a shell or TUI program relies on. The person's choice in Configuration >
//! Keyboard or on the title bar's chip, for the current run only: it is not
//! saved, so every start is App first.

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Policy {
    /// The shell of a focused terminal gets every app shortcut.
    TerminalFirst,
    /// The app's shortcuts run in a focused terminal, except
    /// [`TERMINAL_KEEPS`].
    #[default]
    AppFirst,
}

impl Policy {
    pub const ALL: [Policy; 2] = [Policy::TerminalFirst, Policy::AppFirst];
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
/// spells them) under `policy`: with Terminal first always, a binding that
/// starts with the leader prefix (`leader`) included, so the leader never
/// starts there; with App first only off macOS, and only a
/// chord of [`TERMINAL_KEEPS`] (the app's chords there are ⌘ chords, which
/// no shell or TUI uses, so on macOS nothing else is covered). The keys are
/// the bound ones: on Linux with the command key Super, a chord written with
/// Ctrl moved to Super and is no longer listed.
pub fn covers(keys: &str, policy: Policy, macos: bool, leader: Option<&str>) -> bool {
    let mut strokes = keys.split_whitespace();
    let first = strokes.next().unwrap_or(keys);
    if leader.is_some_and(|prefix| crate::keymap::same_keys(first, prefix)) {
        return policy == Policy::TerminalFirst;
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

    /// Every start is App first.
    #[test]
    fn the_policy_defaults_to_app_first() {
        assert_eq!(Policy::default(), Policy::AppFirst);
        assert!(Policy::ALL.contains(&Policy::AppFirst));
        assert!(Policy::ALL.contains(&Policy::TerminalFirst));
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

    /// The leader starts in a terminal with App first (its sequences are
    /// the app's there, and ⌃Space ⌃Space still sends the shell NUL) and
    /// never with Terminal first: a binding whose first keystroke is the
    /// leader prefix is covered then, on every system; a later keystroke
    /// that equals the prefix does not count.
    #[test]
    fn a_leader_sequence_is_covered_only_with_terminal_first() {
        for macos in [true, false] {
            for keys in ["ctrl-space h", "ctrl-space ctrl-space"] {
                assert!(
                    covers(keys, Policy::TerminalFirst, macos, Some("ctrl-space")),
                    "{keys}"
                );
                assert!(
                    !covers(keys, Policy::AppFirst, macos, Some("ctrl-space")),
                    "{keys}"
                );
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
        // No leader ("leader": null): nothing changes.
        assert!(!covers("ctrl-space h", Policy::AppFirst, true, None));
    }
}
