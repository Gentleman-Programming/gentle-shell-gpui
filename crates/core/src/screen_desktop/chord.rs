//! Global stop shortcuts use the same key names and native codes as screen input.

use crate::keymap::canonical_keystroke;
use crate::screen::{self, Chord, Key};

pub const STOP_ACTION: &str = "gentle::StopDesktopControl";
pub const DEFAULT_STOP: &str = "ctrl-alt-escape";

/// Only single chords with Ctrl, Alt or Super are safe to watch globally.
/// A bare typing key would stop control every time the user types it.
pub fn parse_chord(keys: &str) -> Option<Chord> {
    let stroke = canonical_keystroke(keys);
    if stroke.contains(char::is_whitespace) || stroke.chars().any(char::is_uppercase) {
        return None;
    }
    let chord = screen::parse_chord(&stroke.replace('-', "+")).ok()?;
    let m = chord.modifiers;
    if !(m.ctrl || m.alt || m.cmd)
        || matches!(chord.key, Key::Char(c) if !c.is_ascii_alphanumeric())
    {
        return None;
    }
    Some(chord)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_is_ctrl_alt_escape() {
        assert_eq!(
            parse_chord(DEFAULT_STOP),
            Some(Chord {
                modifiers: screen::Modifiers {
                    ctrl: true,
                    alt: true,
                    ..Default::default()
                },
                key: Key::Escape,
            })
        );
    }

    #[test]
    fn modifier_order_and_aliases_do_not_matter() {
        assert_eq!(parse_chord("alt-ctrl-escape"), parse_chord(DEFAULT_STOP));
        let c = parse_chord("shift-cmd-f9").unwrap();
        assert!(
            c.modifiers.cmd
                && c.modifiers.shift
                && !c.modifiers.ctrl
                && !c.modifiers.alt
                && c.key == Key::F(9)
        );
        assert_eq!(parse_chord("win-k"), parse_chord("super-k"));
    }

    #[test]
    fn what_the_poll_cannot_read_is_refused() {
        for keys in [
            "ctrl-space s",
            "escape",
            "shift-a",
            "fn-ctrl-a",
            "ctrl-f13",
            "ctrl-é",
            "ctrl--",
            "ctrl-A",
            "",
        ] {
            assert_eq!(parse_chord(keys), None, "{keys}");
        }
    }
}
