//! The command key on Linux: the modifier that runs the app's own shortcuts
//! (⌘ on a Mac). Ctrl by default; the person can pick Super (the Windows
//! key) in Configuration › Keyboard, saved in the app's `settings.json`
//! ([`SETTINGS_KEY`]). With Super, a shortcut written with Ctrl uses Super in
//! its place (Ctrl+K becomes Super+K), so Ctrl+letter reaches terminals and
//! the composer; a chord the desktop keeps for itself ([`reserved`]) stays on
//! Ctrl, since the system would take it before the app sees it. Windows
//! keeps Win with any letter or digit for itself, so there the choice
//! doesn't exist and the app's shortcuts stay on Ctrl.

use std::borrow::Cow;

use serde_json::Value;

/// Key of the app's `settings.json`.
pub const SETTINGS_KEY: &str = "commandKey";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CommandKey {
    #[default]
    Ctrl,
    /// Super (or Meta), the Windows key on most keyboards.
    Super,
}

impl CommandKey {
    pub const ALL: [CommandKey; 2] = [CommandKey::Ctrl, CommandKey::Super];

    /// What the settings file calls it.
    pub fn id(self) -> &'static str {
        match self {
            CommandKey::Ctrl => "ctrl",
            CommandKey::Super => "super",
        }
    }

    /// Ctrl unless the file says `"super"`.
    pub fn from_json(value: &Value) -> Self {
        match value.as_str() {
            Some("super") => CommandKey::Super,
            _ => CommandKey::Ctrl,
        }
    }

    pub fn to_json(self) -> Value {
        Value::String(self.id().into())
    }
}

/// The system around the window: whether the person picks the command key,
/// which Super chords it keeps for itself, and what it calls that key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Desktop {
    Mac,
    Windows,
    /// GNOME, Ubuntu's session included.
    Gnome,
    Kde,
    /// Another Linux desktop, or none named: what GNOME and KDE Plasma
    /// keep, together.
    Linux,
}

impl Desktop {
    /// Whether the command key is the person's choice: on Linux only (⌘ on
    /// a Mac; Ctrl on Windows, which reserves Win with any letter or digit).
    pub fn chooses_command_key(self) -> bool {
        matches!(self, Desktop::Gnome | Desktop::Kde | Desktop::Linux)
    }

    /// A Linux session's desktop from `XDG_CURRENT_DESKTOP`, a `:`-separated
    /// list such as `ubuntu:GNOME`.
    pub fn linux(current_desktop: Option<&str>) -> Self {
        let names = current_desktop.unwrap_or_default();
        let named = |wanted: &str| names.split(':').any(|n| n.eq_ignore_ascii_case(wanted));
        if named("KDE") {
            Desktop::Kde
        } else if named("GNOME") {
            Desktop::Gnome
        } else {
            Desktop::Linux
        }
    }

    /// How a shortcut names the platform key: `Cmd` on a Mac, `Win` on
    /// Windows, `Super` on Linux.
    pub fn platform_key(self) -> &'static str {
        match self {
            Desktop::Mac => "Cmd",
            Desktop::Windows => "Win",
            Desktop::Gnome | Desktop::Kde | Desktop::Linux => "Super",
        }
    }
}

/// The keys a command shortcut binds, given its macOS spelling (`cmd-…`)
/// and its spelling elsewhere (`ctrl-…`): `mac` on a Mac; elsewhere `other`,
/// or on Linux with [`CommandKey::Super`] `other` with Super in Ctrl's
/// place, unless the desktop keeps one of those chords, or `other` has a
/// keystroke without Ctrl (`alt-1` stays as it is).
pub fn keys<'a>(mac: &'a str, other: &'a str, key: CommandKey, desktop: Desktop) -> Cow<'a, str> {
    match (desktop, key) {
        (Desktop::Mac, _) => Cow::Borrowed(mac),
        (Desktop::Windows, _) | (_, CommandKey::Ctrl) => Cow::Borrowed(other),
        (_, CommandKey::Super) => {
            let mut spelled = Vec::new();
            for stroke in other.split_whitespace() {
                match super_in_place_of_ctrl(stroke) {
                    Some(chord) if !reserved(&chord, desktop) => spelled.push(chord),
                    _ => return Cow::Borrowed(other),
                }
            }
            Cow::Owned(spelled.join(" "))
        }
    }
}

/// `stroke` with Super where it has Ctrl; `None` without Ctrl, or with
/// Super already.
fn super_in_place_of_ctrl(stroke: &str) -> Option<String> {
    let chord = Chord::parse(stroke);
    if !chord.ctrl || chord.platform {
        return None;
    }
    let mut out = String::from("super-");
    for (on, name) in [(chord.alt, "alt-"), (chord.shift, "shift-")] {
        if on {
            out.push_str(name);
        }
    }
    out.push_str(chord.key);
    Some(out)
}

/// One keystroke's modifiers and key.
struct Chord<'a> {
    ctrl: bool,
    platform: bool,
    alt: bool,
    shift: bool,
    key: &'a str,
}

impl<'a> Chord<'a> {
    /// `modifier-…-key`, modifiers in any order; the key may be `-`
    /// itself (`ctrl--`).
    fn parse(stroke: &'a str) -> Self {
        let mut chord = Chord {
            ctrl: false,
            platform: false,
            alt: false,
            shift: false,
            key: stroke,
        };
        while let Some((head, tail)) = chord.key.split_once('-') {
            let flag = match head {
                "ctrl" | "control" => &mut chord.ctrl,
                "cmd" | "super" | "win" => &mut chord.platform,
                "alt" | "option" => &mut chord.alt,
                "shift" => &mut chord.shift,
                _ => break,
            };
            if tail.is_empty() {
                break;
            }
            *flag = true;
            chord.key = tail;
        }
        chord
    }
}

/// Super's company in a reserved chord, besides Super itself.
const PLAIN: u8 = 0;
const CTRL: u8 = 1;
const ALT: u8 = 2;
const SHIFT: u8 = 4;

/// Keys of a reserved chord.
enum Keys {
    /// `0` to `9`.
    Digits,
    Some(&'static [&'static str]),
}

impl Keys {
    fn contains(&self, key: &str) -> bool {
        match self {
            Keys::Digits => key.len() == 1 && key.as_bytes()[0].is_ascii_digit(),
            Keys::Some(keys) => keys.contains(&key),
        }
    }
}

const ARROWS: &[&str] = &["up", "down", "left", "right"];

/// GNOME's defaults, with Ubuntu's (its dock takes Super+1…0 and Super+Q,
/// its session Super+D).
const GNOME: &[(u8, Keys)] = &[
    (
        PLAIN,
        Keys::Some(&[
            "a", "d", "h", "l", "m", "n", "o", "p", "q", "s", "v", "tab", "`", "space", "escape",
            "up", "down", "left", "right", "pageup", "pagedown", "home", "end",
        ]),
    ),
    (PLAIN, Keys::Digits),
    (
        SHIFT,
        Keys::Some(&[
            "tab", "`", "space", "up", "down", "left", "right", "pageup", "pagedown", "home", "end",
        ]),
    ),
    (CTRL, Keys::Some(&["d"])),
    (CTRL, Keys::Digits),
    (ALT, Keys::Some(&["8", "=", "-", "s"])),
    (ALT, Keys::Some(ARROWS)),
];

/// KDE Plasma 6's defaults.
const KDE: &[(u8, Keys)] = &[
    (
        PLAIN,
        Keys::Some(&[
            "d",
            "e",
            "g",
            "l",
            "p",
            "q",
            "t",
            "v",
            "w",
            ".",
            "=",
            "-",
            "tab",
            "space",
            "pageup",
            "pagedown",
            "printscreen",
        ]),
    ),
    (PLAIN, Keys::Some(ARROWS)),
    (PLAIN, Keys::Digits),
    (
        SHIFT,
        Keys::Some(&[
            "r",
            "s",
            "tab",
            "printscreen",
            "up",
            "down",
            "left",
            "right",
        ]),
    ),
    (CTRL, Keys::Some(&["r"])),
    (CTRL, Keys::Some(ARROWS)),
    (ALT, Keys::Some(&["k", "p", "r"])),
    (ALT, Keys::Some(ARROWS)),
];

/// Whether a Linux desktop keeps `stroke` (one keystroke with Super) for
/// itself: the system acts on it before the app sees it.
pub fn reserved(stroke: &str, desktop: Desktop) -> bool {
    let chord = Chord::parse(stroke);
    if !chord.platform {
        return false;
    }
    let others = (chord.ctrl as u8 * CTRL) | (chord.alt as u8 * ALT) | (chord.shift as u8 * SHIFT);
    let rules: &[&[(u8, Keys)]] = match desktop {
        Desktop::Mac | Desktop::Windows => &[],
        Desktop::Gnome => &[GNOME],
        Desktop::Kde => &[KDE],
        Desktop::Linux => &[GNOME, KDE],
    };
    rules
        .iter()
        .flat_map(|rules| rules.iter())
        .any(|(mods, keys)| *mods == others && keys.contains(chord.key))
}

/// A binding as a shortcut list shows it: `Ctrl+Shift+T`, `Win+K`,
/// `Super+K`, `Cmd+T` (named keys in words or arrows).
pub fn display(keys: &str, desktop: Desktop) -> String {
    let mut rest = keys;
    let mut parts = Vec::new();
    while let Some((modifier, key)) = rest.split_once('-') {
        let name = match modifier {
            "cmd" | "super" | "win" => desktop.platform_key(),
            "ctrl" => "Ctrl",
            "shift" => "Shift",
            "alt" => "Alt",
            _ => break,
        };
        parts.push(name.to_owned());
        rest = key;
    }
    parts.push(match rest {
        "escape" => "Esc".into(),
        "backspace" => "Backspace".into(),
        "delete" => "Delete".into(),
        "insert" => "Insert".into(),
        "enter" => "Enter".into(),
        "tab" => "Tab".into(),
        "up" => "↑".into(),
        "down" => "↓".into(),
        "left" => "←".into(),
        "right" => "→".into(),
        "pageup" => "Page Up".into(),
        "pagedown" => "Page Down".into(),
        key => key.to_ascii_uppercase(),
    });
    parts.join("+")
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_OFF_MAC: [Desktop; 4] = [
        Desktop::Windows,
        Desktop::Gnome,
        Desktop::Kde,
        Desktop::Linux,
    ];

    #[test]
    fn the_setting_defaults_to_ctrl_and_round_trips() {
        assert_eq!(CommandKey::default(), CommandKey::Ctrl);
        for key in CommandKey::ALL {
            assert_eq!(CommandKey::from_json(&key.to_json()), key);
        }
        for odd in [Value::Null, Value::Bool(true), Value::String("win".into())] {
            assert_eq!(CommandKey::from_json(&odd), CommandKey::Ctrl, "{odd}");
        }
    }

    #[test]
    fn a_mac_keeps_its_command_keys_whatever_the_choice() {
        for key in CommandKey::ALL {
            assert_eq!(keys("cmd-k", "ctrl-k", key, Desktop::Mac), "cmd-k");
        }
    }

    /// Windows keeps Win with any letter or digit for itself: there the
    /// choice doesn't exist, and a saved Super is ignored.
    #[test]
    fn only_linux_offers_the_choice_and_windows_stays_on_ctrl() {
        for desktop in [Desktop::Gnome, Desktop::Kde, Desktop::Linux] {
            assert!(desktop.chooses_command_key(), "{desktop:?}");
        }
        for desktop in [Desktop::Mac, Desktop::Windows] {
            assert!(!desktop.chooses_command_key(), "{desktop:?}");
        }
        for other in ["ctrl-shift-w", "ctrl-k", "ctrl-]"] {
            assert_eq!(
                keys("cmd-x", other, CommandKey::Super, Desktop::Windows),
                other
            );
        }
    }

    #[test]
    fn ctrl_keeps_the_keys_written_for_windows_and_linux() {
        for desktop in ALL_OFF_MAC {
            assert_eq!(
                keys("cmd-d", "ctrl-shift-d", CommandKey::Ctrl, desktop),
                "ctrl-shift-d"
            );
        }
    }

    /// Super takes Ctrl's place, other modifiers kept in order.
    #[test]
    fn super_takes_the_place_of_ctrl() {
        for (other, expected) in [
            ("ctrl-shift-t", "super-shift-t"),
            ("ctrl-alt-shift-e", "super-alt-shift-e"),
            ("shift-ctrl-w", "super-shift-w"),
            ("ctrl-]", "super-]"),
            ("ctrl--", "super--"),
        ] {
            assert_eq!(
                keys("cmd-x", other, CommandKey::Super, Desktop::Gnome),
                expected,
                "{other}"
            );
        }
        assert_eq!(
            keys("cmd-k", "ctrl-k", CommandKey::Super, Desktop::Gnome),
            "super-k"
        );
    }

    #[test]
    fn a_chord_without_ctrl_stays_as_it_is() {
        assert_eq!(
            keys("ctrl-cmd-1", "alt-1", CommandKey::Super, Desktop::Kde),
            "alt-1"
        );
        // A sequence moves only when every keystroke has Ctrl.
        assert_eq!(
            keys("cmd-k", "ctrl-a k", CommandKey::Super, Desktop::Kde),
            "ctrl-a k"
        );
        assert_eq!(
            keys("cmd-k", "ctrl-a ctrl-k", CommandKey::Super, Desktop::Kde),
            "super-a super-k"
        );
    }

    /// A chord the desktop keeps stays on Ctrl: the system would act on it
    /// before the app sees it.
    #[test]
    fn a_reserved_chord_stays_on_ctrl() {
        // GNOME: Super+L locks, Super+V lists notifications; KDE Plasma:
        // Super+W is the overview, Super+E opens Dolphin.
        assert_eq!(
            keys("cmd-l", "ctrl-l", CommandKey::Super, Desktop::Gnome),
            "ctrl-l"
        );
        assert_eq!(
            keys("cmd-v", "ctrl-v", CommandKey::Super, Desktop::Gnome),
            "ctrl-v"
        );
        assert_eq!(
            keys("cmd-w", "ctrl-w", CommandKey::Super, Desktop::Kde),
            "ctrl-w"
        );
        assert_eq!(
            keys("cmd-w", "ctrl-w", CommandKey::Super, Desktop::Gnome),
            "super-w"
        );
        // A desktop the app doesn't know keeps what either one does.
        assert_eq!(
            keys("cmd-w", "ctrl-w", CommandKey::Super, Desktop::Linux),
            "ctrl-w"
        );
        assert_eq!(
            keys("cmd-v", "ctrl-v", CommandKey::Super, Desktop::Linux),
            "ctrl-v"
        );
    }

    #[test]
    fn what_each_desktop_reserves() {
        for stroke in ["super-l", "super-tab", "super-space", "super-1"] {
            for desktop in [Desktop::Gnome, Desktop::Kde, Desktop::Linux] {
                assert!(reserved(stroke, desktop), "{stroke} on {desktop:?}");
            }
        }
        for stroke in ["super-k", "super-shift-t", "super-b", "super-o"] {
            assert!(!reserved(stroke, Desktop::Kde), "{stroke}");
        }
        assert!(reserved("super-o", Desktop::Gnome));
        // Only chords with Super: Ctrl+L is the app's (and the shell's).
        assert!(!reserved("ctrl-l", Desktop::Gnome));
        assert!(!reserved("super-l", Desktop::Mac));
    }

    #[test]
    fn the_linux_desktop_comes_from_its_session() {
        assert_eq!(Desktop::linux(Some("ubuntu:GNOME")), Desktop::Gnome);
        assert_eq!(Desktop::linux(Some("GNOME")), Desktop::Gnome);
        assert_eq!(Desktop::linux(Some("KDE")), Desktop::Kde);
        assert_eq!(Desktop::linux(Some("kde")), Desktop::Kde);
        assert_eq!(Desktop::linux(Some("X-Cinnamon")), Desktop::Linux);
        assert_eq!(Desktop::linux(Some("")), Desktop::Linux);
        assert_eq!(Desktop::linux(None), Desktop::Linux);
    }

    #[test]
    fn a_shortcut_reads_with_the_platform_key_named_for_its_system() {
        assert_eq!(display("cmd-t", Desktop::Mac), "Cmd+T");
        assert_eq!(display("super-shift-t", Desktop::Gnome), "Super+Shift+T");
        assert_eq!(
            display("ctrl-alt-pagedown", Desktop::Kde),
            "Ctrl+Alt+Page Down"
        );
        assert_eq!(display("ctrl--", Desktop::Linux), "Ctrl+-");
        assert_eq!(display("g g", Desktop::Linux), "G G");
    }
}
