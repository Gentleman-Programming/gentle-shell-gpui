//! Keystroke → PTY byte mapping (xterm conventions, and the kitty keyboard
//! protocol when the program inside asks for it).
//!
//! Every key reaches [`encode`], which never drops one: plain printable text
//! is delivered through the platform input handler (so dead keys and IMEs
//! compose) unless the program asked for all keys as escape codes; named
//! keys, Ctrl chords and Alt-as-Meta are encoded here in xterm's legacy
//! forms; what legacy encoding cannot say (⌘ / Super chords, F13 and up,
//! Ctrl with a digit or a non-ASCII key) and everything a program that
//! enabled the kitty flags asked for goes out as `CSI u`.

use std::cell::Cell;

use gpui_kit::{Action, Keystroke, actions};
use rio_vt::ansi::KeyboardModes;

const ESC: u8 = 0x1b;

/// Plain Tab: the shell's own completion.
pub(crate) const TAB: &[u8] = b"\t";
/// Shift+Tab: xterm's back-tab (completion paging, menu navigation).
pub(crate) const BACK_TAB: &[u8] = b"\x1b[Z";

/// The terminal's key context. Plain Tab and Shift+Tab belong to the shell
/// here; the window's Root binds them to focus traversal.
pub(crate) const CONTEXT: &str = "Terminal";

actions!(terminal, [Complete, BackTab, Copy, Paste, PasteOrCtrlV]);

/// Ctrl+V, the paste key a program inside reads (pi, Gentle Shell): on macOS
/// the pane hands ⌘V over as it while a full-screen program runs.
pub(crate) const CTRL_V: &[u8] = b"\x16";

/// A keystroke the terminal sends to the shell as if it were typed, through
/// the same encoding as its other keys: the leader pressed twice delivers the
/// leader itself (⌃Space twice is NUL).
#[derive(Clone, PartialEq, Action)]
#[action(namespace = terminal, no_json)]
pub(crate) struct SendKeystroke(pub Keystroke);

// The terminal's key bindings, registered from the app's defaults like every
// other feature's `bind_keys`: a keymap reload binds them again instead of
// relying on the first terminal to install them once.
crate::app::shortcuts::define_shortcuts! {
    bind_keys, shortcut_catalog;
    // Plain Tab and Shift+Tab: the two keys the Root would otherwise use to
    // move focus away from the shell.
    ("Terminal", "", "tab", Complete, Some(CONTEXT)),
    ("Terminal", "", "shift-tab", BackTab, Some(CONTEXT)),
    // Bound in the terminal's context, so they outrank the Root's Copy (which
    // would copy text selected elsewhere in the window instead).
    ("Terminal", "Copy selection", if cfg!(target_os = "macos") { "cmd-c" } else { "ctrl-shift-c" }, Copy, Some(CONTEXT)),
    ("Terminal", "Paste", if cfg!(target_os = "macos") { "cmd-v" } else { "ctrl-shift-v" }, Paste, Some(CONTEXT)),
    #[cfg(not(target_os = "macos"))]
    ("Terminal", "Copy selection (alternative)", "ctrl-insert", Copy, Some(CONTEXT)),
    #[cfg(not(target_os = "macos"))]
    ("Terminal", "Paste (alternative)", "shift-insert", Paste, Some(CONTEXT)),
    // Windows terminals also paste on a plain Ctrl+V at the shell prompt;
    // while a full-screen program holds the alternate screen it is handed
    // over as ^V (Vim's block selection), as it is everywhere on Linux
    // (quoted insert). Which one is decided when the key is pressed.
    #[cfg(windows)]
    ("Terminal", "Paste (Windows)", "ctrl-v", PasteOrCtrlV, Some(CONTEXT)),
    // Off macOS the Root binds Ctrl+C to Copy; in a terminal it is the
    // shell's interrupt, even while text is selected elsewhere in the window.
    #[cfg(not(target_os = "macos"))]
    ("Terminal", "", "ctrl-c", gpui_kit::NoAction, Some(CONTEXT)),
}

/// A key event the terminal encodes: the press, the platform's repeat of a
/// held key, or its release (sent only when the program asked for event
/// types).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KeyPress {
    Down,
    Repeat,
    Release,
}

thread_local! {
    /// "Alt / Option is Meta" (Configuration › Keyboard): on, no Alt chord
    /// composes. Key handlers run on the main thread, where it is set.
    static ALT_AS_META: Cell<bool> = const { Cell::new(false) };
}

/// Whether Alt / Option is Meta for every key; off, the platform's compose
/// keys (macOS Option, Windows AltGr) type their characters.
pub(crate) fn alt_as_meta() -> bool {
    ALT_AS_META.with(|on| on.get())
}

/// Choose it for this thread; the app's is the main thread.
pub(crate) fn set_alt_as_meta(on: bool) {
    ALT_AS_META.with(|flag| flag.set(on));
}

/// Whether this keystroke is ordinary text that the platform input handler
/// will deliver (and compose) for us.
pub(crate) fn is_text_input(ks: &Keystroke) -> bool {
    let m = &ks.modifiers;
    if m.control || m.platform || m.function {
        return false;
    }
    if m.alt {
        return alt_composes(ks);
    }
    let Some(text) = ks.key_char.as_deref() else {
        return false;
    };
    !text.is_empty() && !text.chars().any(char::is_control)
}

/// On macOS, Option is also the layout's compose key: Option+2 types `@` and
/// Option+Ñ composes `~` on Spanish layouts. With "Alt / Option is Meta" on,
/// nothing composes. Otherwise treat Option as Meta for every
/// letter (Option+B, Option+E, Shift+Option+N go to the shell as Meta, never
/// to a dead key), and let it compose only for the other keys, when the base
/// key is ASCII and does not compose an ASCII character.
fn alt_composes(ks: &Keystroke) -> bool {
    if alt_as_meta() || !cfg!(target_os = "macos") || !ks.modifiers.alt {
        return false;
    }
    // Every ASCII letter is Meta, dead key or not.
    if ks.key.len() == 1 && ks.key.starts_with(|c: char| c.is_ascii_alphabetic()) {
        return false;
    }
    if ks
        .key_char
        .as_deref()
        .is_some_and(|text| text.chars().any(char::is_control))
    {
        return false;
    }
    // Non-ASCII base keys (e.g. Spanish Option+Ñ) are never ASCII Meta
    // chords: let macOS text input deliver or compose them instead of
    // sending ESC + multi-byte UTF-8.
    if single_char(&ks.key).is_some_and(|c| !c.is_ascii()) {
        return true;
    }
    match ks.key_char.as_deref() {
        Some(text) => {
            let mut chars = text.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) => c.is_ascii_graphic() && !ks.key.eq_ignore_ascii_case(text),
                // GPUI's macOS platform flushes Option dead keys with Option+Space
                // (NBSP), yielding "<ascii-dead-key>\u{00a0}".
                (Some(c), Some('\u{00a0}')) if chars.next().is_none() => {
                    c.is_ascii_graphic() && !ks.key.eq_ignore_ascii_case(&c.to_string())
                }
                _ => false,
            }
        }
        None => false,
    }
}

/// On Windows AltGr arrives as Ctrl+Alt: AltGr+2 types `@` on Spanish and
/// German layouts. The platform flags keys whose modifiers change the
/// character (`prefer_character_input`); those are text, not Ctrl chords,
/// unless Alt / Option is set to be Meta.
pub(crate) fn altgr_composes(ks: &Keystroke, prefer_character_input: bool) -> bool {
    let m = &ks.modifiers;
    !alt_as_meta()
        && prefer_character_input
        && m.control
        && m.alt
        && !m.platform
        && ks
            .key_char
            .as_deref()
            .is_some_and(|text| !text.is_empty() && !text.chars().any(char::is_control))
}

/// The xterm modifier parameter: 1 + shift + 2·alt + 4·ctrl. The kitty
/// protocol reads the same bits, and 8 more for super (⌘ on macOS).
fn modifier_param(ks: &Keystroke) -> u32 {
    let m = &ks.modifiers;
    1 + m.shift as u32 + 2 * m.alt as u32 + 4 * m.control as u32 + 8 * m.platform as u32
}

fn csi_letter(letter: char, ks: &Keystroke, app_cursor: bool) -> Vec<u8> {
    let param = modifier_param(ks);
    if param > 1 {
        format!("\x1b[1;{param}{letter}").into_bytes()
    } else if app_cursor {
        format!("\x1bO{letter}").into_bytes()
    } else {
        format!("\x1b[{letter}").into_bytes()
    }
}

/// The event-type sub-field of the modifiers parameter, when asked for.
fn event_param(event: Option<KeyPress>) -> &'static str {
    match event {
        Some(KeyPress::Release) => ":3",
        Some(KeyPress::Repeat) => ":2",
        _ => "",
    }
}

/// The arrows, Home, End and F1, F2, F4 in the kitty protocol: never
/// `CSI u`, always their letter form `CSI 1;modifiers[:event] X`.
fn legacy_letter_key(ks: &Keystroke, event: Option<KeyPress>) -> Option<Vec<u8>> {
    let letter = match ks.key.as_str() {
        "up" => 'A',
        "down" => 'B',
        "right" => 'C',
        "left" => 'D',
        "home" => 'H',
        "end" => 'F',
        "f1" => 'P',
        "f2" => 'Q',
        "f4" => 'S',
        _ => return None,
    };
    let param = modifier_param(ks);
    let event = event_param(event);
    Some(if param > 1 || !event.is_empty() {
        format!("\x1b[1;{param}{event}{letter}").into_bytes()
    } else {
        format!("\x1b[{letter}").into_bytes()
    })
}

fn csi_tilde(code: u8, ks: &Keystroke) -> Vec<u8> {
    let param = modifier_param(ks);
    if param > 1 {
        format!("\x1b[{code};{param}~").into_bytes()
    } else {
        format!("\x1b[{code}~").into_bytes()
    }
}

fn ss3_function(letter: char, ks: &Keystroke) -> Vec<u8> {
    let param = modifier_param(ks);
    if param > 1 {
        format!("\x1b[1;{param}{letter}").into_bytes()
    } else {
        format!("\x1bO{letter}").into_bytes()
    }
}

fn with_meta(alt: bool, mut bytes: Vec<u8>) -> Vec<u8> {
    if alt {
        bytes.insert(0, ESC);
    }
    bytes
}

fn control_byte(c: char) -> Option<u8> {
    Some(match c {
        'a'..='z' => c as u8 & 0x1f,
        'A'..='Z' => c as u8 & 0x1f,
        '@' | '2' | ' ' => 0x00,
        '[' | '3' => 0x1b,
        '\\' | '4' => 0x1c,
        ']' | '5' => 0x1d,
        '^' | '6' => 0x1e,
        '_' | '-' | '7' | '/' => 0x1f,
        '8' | '?' => 0x7f,
        _ => return None,
    })
}

fn single_char(key: &str) -> Option<char> {
    let mut chars = key.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) => Some(c),
        _ => None,
    }
}

/// Insert, Delete, PageUp, PageDown, F3 and F5–F12 in the kitty protocol:
/// never `CSI u` (their numbers are not key codes), always `CSI n[;mods[:event]]~`.
fn legacy_tilde_key(ks: &Keystroke, event: Option<KeyPress>) -> Option<Vec<u8>> {
    let code = match ks.key.as_str() {
        "insert" => 2,
        "delete" => 3,
        "pageup" => 5,
        "pagedown" => 6,
        "f3" => 13,
        "f5" => 15,
        "f6" => 17,
        "f7" => 18,
        "f8" => 19,
        "f9" => 20,
        "f10" => 21,
        "f11" => 23,
        "f12" => 24,
        _ => return None,
    };
    let param = modifier_param(ks);
    let event = event_param(event);
    Some(if param > 1 || !event.is_empty() {
        format!("\x1b[{code};{param}{event}~").into_bytes()
    } else {
        format!("\x1b[{code}~").into_bytes()
    })
}

/// The kitty protocol's number for a functional key, by GPUI's name for it.
/// F13 and up have no legacy encoding: this is the only way they travel.
fn functional_codepoint(key: &str) -> Option<u32> {
    Some(match key {
        "escape" => 27,
        "enter" => 13,
        "tab" => 9,
        "backspace" => 127,
        "space" => 32,
        "insert" => 2,
        "delete" => 3,
        "pageup" => 5,
        "pagedown" => 6,
        "home" => 7,
        "end" => 8,
        "capslock" => 57358,
        "scrolllock" => 57359,
        "numlock" => 57360,
        "printscreen" => 57361,
        "pause" => 57362,
        "menu" => 57363,
        other => {
            let number = other.strip_prefix('f')?;
            let number: u32 = number.parse().ok()?;
            (1..=35).contains(&number).then_some(57363 + number)?
        }
    })
}

/// A modifier pressed alone, by GPUI's name for the key.
fn bare_modifier(key: &str) -> Option<u32> {
    Some(match key {
        "shift" => 57441,
        "control" | "ctrl" => 57442,
        "alt" | "option" => 57443,
        "platform" | "cmd" | "command" | "super" | "meta" | "win" => 57444,
        _ => return None,
    })
}

/// The key the program is told was pressed: a text key's own character
/// (lowercase, before modifiers), else its functional number.
fn key_codepoint(ks: &Keystroke) -> Option<u32> {
    functional_codepoint(&ks.key).or_else(|| single_char(&ks.key).map(|c| c as u32))
}

/// The character Shift would type on this key, when it is one character.
fn shifted_char(ks: &Keystroke) -> Option<char> {
    let text = ks.key_char.as_deref()?;
    let mut chars = text.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) if !c.is_control() => Some(c),
        _ => None,
    }
}

/// The shifted key of the alternate-key report: for an Alt chord of an
/// ASCII letter, the letter's uppercase, since what the platform composes
/// (macOS Option+Shift+A, `Å`) is no shifted key; for any other key, the
/// character Shift types on it.
fn shifted_alternate(ks: &Keystroke) -> Option<char> {
    if ks.modifiers.alt
        && let Some(base) = single_char(&ks.key)
        && base.is_ascii_alphabetic()
    {
        return Some(base.to_ascii_uppercase());
    }
    shifted_char(ks)
}

/// The kitty `CSI u` form: `ESC [ key[:shifted[:base]] ; modifiers[:event][;text] u`.
/// The shifted and base keys are reported only under Shift: a character
/// another modifier composes (macOS Option+B, `∫`) is no shifted key.
fn csi_u(
    ks: &Keystroke,
    codepoint: u32,
    event: Option<KeyPress>,
    alternates: bool,
    text: Option<u32>,
) -> Vec<u8> {
    let mut key = codepoint.to_string();
    if alternates
        && ks.modifiers.shift
        && let (Some(shifted), Some(base)) = (shifted_alternate(ks), single_char(&ks.key))
        && shifted != base
    {
        key.push_str(&format!(":{}:{}", shifted as u32, base as u32));
    }
    let event = event_param(event);
    let text = text.map_or_else(String::new, |text| format!(";{text}"));
    format!("\x1b[{key};{}{event}{text}u", modifier_param(ks)).into_bytes()
}

/// Whether no Ctrl, Alt, ⌘ / Super or Fn is held: the key is plain text.
fn is_plain(ks: &Keystroke) -> bool {
    let m = &ks.modifiers;
    !(m.control || m.alt || m.platform || m.function)
}

/// The text a press of a plain key produces, under `REPORT_ASSOCIATED_TEXT`:
/// the third field of the modifiers parameter, when the key's character is
/// one non-control character. Nothing for a chord or a release.
fn associated_text(ks: &Keystroke, keyboard: KeyboardModes, press: KeyPress) -> Option<u32> {
    (keyboard.contains(KeyboardModes::REPORT_ASSOCIATED_TEXT)
        && is_plain(ks)
        && press != KeyPress::Release)
        .then(|| shifted_char(ks))
        .flatten()
        .map(|c| c as u32)
}

/// Esc in the kitty protocol's disambiguate mode: `CSI 27u`, with the
/// modifier and event parameters only when there is something to say.
fn escape_report(ks: &Keystroke, event: Option<KeyPress>) -> Vec<u8> {
    if modifier_param(ks) > 1 || event.is_some() {
        return csi_u(ks, 27, event, false, None);
    }
    b"\x1b[27u".to_vec()
}

/// ⌘ alone with Backspace, Delete, ← or →: the shell's own line editing
/// (kill to the start or end of the line, start and end of line) on macOS,
/// with no Kitty flag on, and on the main screen only: a full-screen
/// program (`alt_screen`) gets the chord.
pub(crate) fn mac_chord(
    ks: &Keystroke,
    keyboard: KeyboardModes,
    alt_screen: bool,
) -> Option<Vec<u8>> {
    let m = &ks.modifiers;
    if !cfg!(target_os = "macos")
        || alt_screen
        || !keyboard.is_empty()
        || !m.platform
        || m.control
        || m.alt
        || m.shift
        || m.function
    {
        return None;
    }
    Some(match ks.key.as_str() {
        "backspace" => vec![0x15],
        "delete" => vec![0x0b],
        "left" => vec![0x01],
        "right" => vec![0x05],
        _ => return None,
    })
}

/// Where a key scrolls the scrollback instead of reaching the shell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScrollKey {
    Top,
    Bottom,
    PageUp,
    PageDown,
}

/// ⌘ alone with ↑ / ↓ on macOS, and Shift+Page Up / Page Down everywhere:
/// a scroll of the scrollback, with no Kitty flag on and no Ctrl or Alt.
pub(crate) fn scroll_key(ks: &Keystroke, keyboard: KeyboardModes) -> Option<ScrollKey> {
    let m = &ks.modifiers;
    if !keyboard.is_empty() || m.control || m.alt {
        return None;
    }
    match (ks.key.as_str(), m.platform, m.shift) {
        ("up", true, false) if cfg!(target_os = "macos") => Some(ScrollKey::Top),
        ("down", true, false) if cfg!(target_os = "macos") => Some(ScrollKey::Bottom),
        ("pageup", false, true) => Some(ScrollKey::PageUp),
        ("pagedown", false, true) => Some(ScrollKey::PageDown),
        _ => None,
    }
}

/// The bytes for `ks` as `press`, given the keyboard modes the program asked
/// for: never a key dropped, empty only for what nothing can carry (a bare
/// modifier, or an unknown key, while the program asked for nothing).
/// `disambiguate` is the kitty protocol's own flag (not `modifyOtherKeys`,
/// which the caller folds into `keyboard` for the chords it disambiguates);
/// `alt_screen`, that a full-screen program owns the screen.
pub(crate) fn encode(
    ks: &Keystroke,
    app_cursor: bool,
    keyboard: KeyboardModes,
    press: KeyPress,
    disambiguate: bool,
    alt_screen: bool,
) -> Vec<u8> {
    let events = keyboard.contains(KeyboardModes::REPORT_EVENT_TYPES);
    let all = keyboard.contains(KeyboardModes::REPORT_ALL_KEYS_AS_ESC);
    let alternates = keyboard.contains(KeyboardModes::REPORT_ALTERNATE_KEYS);
    // Releases exist only as `CSI u`, and only when asked for.
    let event = events.then_some(press);
    if let Some(code) = bare_modifier(&ks.key) {
        return if events || all {
            csi_u(ks, code, Some(press), false, None)
        } else {
            Vec::new()
        };
    }
    if let Some(bytes) = mac_chord(ks, keyboard, alt_screen) {
        return bytes;
    }
    // The arrows, Home, End and F1–F4 keep their letter form, and Insert,
    // Delete, PageUp, PageDown, F3 and F5–F12 their tilde form, whatever was
    // asked (a ⌘ chord of them too: no legacy encoding says it otherwise).
    if events || all || ks.modifiers.platform {
        if let Some(bytes) = legacy_letter_key(ks, event) {
            return bytes;
        }
        if let Some(bytes) = legacy_tilde_key(ks, event) {
            return bytes;
        }
    }
    // Enter, Tab and Backspace release only with every key as escape codes,
    // so a shell prompt stays usable after a program that asked for events
    // ends without resetting the mode.
    // Under event types alone a key that produces text repeats as its bytes
    // and has no release: those need every key as escape codes, so a shell
    // prompt stays usable when a program leaves the mode set.
    let plain = is_plain(ks);
    let text_key = plain
        && (single_char(&ks.key).is_some()
            || matches!(ks.key.as_str(), "enter" | "tab" | "backspace" | "space"));
    if events && !all && text_key && press != KeyPress::Down {
        return if press == KeyPress::Repeat {
            key_to_bytes_with(ks, app_cursor, disambiguate).unwrap_or_default()
        } else {
            Vec::new()
        };
    }
    if press == KeyPress::Release || (events && press == KeyPress::Repeat) {
        return if events {
            key_codepoint(ks).map_or_else(Vec::new, |cp| {
                csi_u(
                    ks,
                    cp,
                    Some(press),
                    alternates,
                    associated_text(ks, keyboard, press),
                )
            })
        } else {
            Vec::new()
        };
    }
    // Everything as escape codes, or what legacy encoding cannot say.
    let text = associated_text(ks, keyboard, press);
    if all || ks.modifiers.platform {
        return key_codepoint(ks)
            .map_or_else(Vec::new, |cp| csi_u(ks, cp, event, alternates, text));
    }
    // The kitty protocol's disambiguate flag: Esc and a Ctrl chord are told
    // apart from text, as `CSI u` reports. Ctrl+C keeps its byte: it is the
    // interrupt every program reads raw, and the pane's own double press.
    // A functional key keeps its letter or tilde form: its number is a
    // parameter of that form, not a codepoint.
    if disambiguate && !ks.modifiers.platform {
        if ks.key == "escape" {
            return escape_report(ks, event);
        }
        if ks.modifiers.control && !is_interrupt(ks) {
            if let Some(bytes) =
                legacy_letter_key(ks, event).or_else(|| legacy_tilde_key(ks, event))
            {
                return bytes;
            }
            if let Some(cp) = key_codepoint(ks) {
                return csi_u(ks, cp, event, alternates, None);
            }
        }
    }
    match key_to_bytes_with(ks, app_cursor, disambiguate) {
        Some(bytes) => bytes,
        None => {
            key_codepoint(ks).map_or_else(Vec::new, |cp| csi_u(ks, cp, event, alternates, text))
        }
    }
}

/// Bytes to send to the PTY for a keystroke in xterm's legacy forms, or
/// `None` when they cannot say it: unknown keys, and ⌘ / Super chords (the
/// app's own on macOS and Linux, where its Ctrl chords come here).
pub(crate) fn key_to_bytes(ks: &Keystroke, app_cursor: bool) -> Option<Vec<u8>> {
    let m = &ks.modifiers;
    if m.platform {
        return None;
    }
    let named = match ks.key.as_str() {
        "enter" => Some(with_meta(m.alt, b"\r".to_vec())),
        "backspace" => Some(if m.control {
            vec![0x08]
        } else {
            with_meta(m.alt, vec![0x7f])
        }),
        "tab" => Some(if m.shift {
            BACK_TAB.to_vec()
        } else {
            with_meta(m.alt, TAB.to_vec())
        }),
        "escape" => Some(vec![ESC]),
        "space" => Some(if m.control {
            with_meta(m.alt, vec![0])
        } else {
            with_meta(m.alt, b" ".to_vec())
        }),
        "up" => Some(csi_letter('A', ks, app_cursor)),
        "down" => Some(csi_letter('B', ks, app_cursor)),
        "right" => Some(csi_letter('C', ks, app_cursor)),
        "left" => Some(csi_letter('D', ks, app_cursor)),
        "home" => Some(csi_letter('H', ks, app_cursor)),
        "end" => Some(csi_letter('F', ks, app_cursor)),
        "insert" => Some(csi_tilde(2, ks)),
        "delete" => Some(csi_tilde(3, ks)),
        "pageup" => Some(csi_tilde(5, ks)),
        "pagedown" => Some(csi_tilde(6, ks)),
        "f1" => Some(ss3_function('P', ks)),
        "f2" => Some(ss3_function('Q', ks)),
        "f3" => Some(ss3_function('R', ks)),
        "f4" => Some(ss3_function('S', ks)),
        "f5" => Some(csi_tilde(15, ks)),
        "f6" => Some(csi_tilde(17, ks)),
        "f7" => Some(csi_tilde(18, ks)),
        "f8" => Some(csi_tilde(19, ks)),
        "f9" => Some(csi_tilde(20, ks)),
        "f10" => Some(csi_tilde(21, ks)),
        "f11" => Some(csi_tilde(23, ks)),
        "f12" => Some(csi_tilde(24, ks)),
        _ => None,
    };
    if named.is_some() {
        return named;
    }

    if m.control {
        let c = single_char(&ks.key)?;
        return control_byte(c).map(|b| with_meta(m.alt, vec![b]));
    }

    if alt_composes(ks) {
        return ks
            .key_char
            .as_deref()
            .filter(|text| {
                let mut chars = text.chars();
                matches!((chars.next(), chars.next()), (Some(c), None) if !c.is_control())
            })
            .map(|text| text.as_bytes().to_vec());
    }

    if m.alt {
        let c = single_char(&ks.key)?;
        // Meta prefixes (ESC + byte) only exist for ASCII; prepending ESC to
        // multi-byte UTF-8 splits the character in shells like Zsh.
        if !c.is_ascii() {
            return None;
        }
        let c = if m.shift { c.to_ascii_uppercase() } else { c };
        let mut bytes = vec![ESC];
        bytes.extend_from_slice(c.to_string().as_bytes());
        return Some(bytes);
    }

    if let Some(text) = ks.key_char.as_deref().filter(|t| !t.is_empty()) {
        return Some(text.as_bytes().to_vec());
    }
    let c = single_char(&ks.key)?;
    let c = if m.shift { c.to_ascii_uppercase() } else { c };
    Some(c.to_string().into_bytes())
}

/// Whether this keystroke sends the shell an interrupt (ETX, Ctrl+C) and
/// nothing else: the key a double press of closes an idle pane.
pub(crate) fn is_interrupt(ks: &Keystroke) -> bool {
    key_to_bytes(ks, false).as_deref() == Some(&[0x03])
}

/// [`key_to_bytes`] for a program that asked for its keys disambiguated
/// (`modifyOtherKeys` or the kitty keyboard protocol). A Ctrl+Shift key is
/// then the `CSI u` form (`ESC[114;6u` for Ctrl+Shift+R): its control byte
/// (0x12) is Ctrl+R's, so the Shift would be lost, as it is to a program
/// that asked for nothing.
pub(crate) fn key_to_bytes_with(
    ks: &Keystroke,
    app_cursor: bool,
    modified: bool,
) -> Option<Vec<u8>> {
    let m = &ks.modifiers;
    // Backspace is no single character: its `CSI u` codepoint is DEL's, 127.
    let key = match (single_char(&ks.key).filter(char::is_ascii), ks.key.as_str()) {
        (None, "backspace") => Some(char::from(0x7f)),
        (key, _) => key,
    };
    if let (true, Some(c)) = (modified && m.control && m.shift && !m.platform, key) {
        let param = modifier_param(ks);
        return Some(format!("\x1b[{};{param}u", c as u32).into_bytes());
    }
    // An Alt (Option) chord too: told apart from the key without it, Shift
    // included, as Ctrl+Shift is.
    if let (true, Some(c)) = (modified && m.alt && !m.platform, key) {
        let param = modifier_param(ks);
        return Some(format!("\x1b[{};{param}u", c as u32).into_bytes());
    }
    key_to_bytes(ks, app_cursor)
}

#[cfg(test)]
mod tests {
    use super::{
        KeyPress, ScrollKey, altgr_composes, encode, is_interrupt, is_text_input, key_to_bytes,
        key_to_bytes_with, scroll_key, set_alt_as_meta,
    };
    use gpui_kit::{KeyBinding, KeyContext, Keystroke, Modifiers, TestAppContext};
    use rio_vt::ansi::KeyboardModes;

    /// The action the app's key map routes `key` to while `contexts` (the
    /// window's Root, then the focused view's) apply, if any.
    fn route(
        cx: &mut TestAppContext,
        key: &'static str,
        contexts: &[&str],
    ) -> Option<&'static str> {
        let contexts: Vec<KeyContext> = contexts
            .iter()
            .map(|context| KeyContext::parse(context).unwrap())
            .collect();
        let keymap = cx.update(|cx| cx.key_bindings());
        let (route, pending) = keymap
            .borrow()
            .bindings_for_input(&[Keystroke::parse(key).unwrap()], &contexts);
        assert!(!pending, "{key} starts a longer binding sequence");
        route.first().map(|binding| binding.action().name())
    }

    /// [`route`] for a key that must be bound.
    fn routed_action(
        cx: &mut TestAppContext,
        key: &'static str,
        contexts: &[&str],
    ) -> &'static str {
        route(cx, key, contexts).unwrap_or_else(|| panic!("{key} is not bound in {contexts:?}"))
    }

    /// Plain Tab in a focused terminal is the shell's: it resolves to the
    /// terminal's own action, not to gpui-base's Root focus traversal.
    #[gpui::test]
    fn plain_tab_in_a_focused_terminal_reaches_the_shell(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        cx.update(super::bind_keys);
        assert_eq!(
            routed_action(cx, "tab", &["Root", "Terminal"]),
            "terminal::Complete",
            "plain Tab in a terminal must reach the shell, not move focus"
        );
    }

    /// Shift+Tab is the shell's back-tab (menus, completion paging), not the
    /// Root's reverse focus traversal.
    #[gpui::test]
    fn shift_tab_in_a_focused_terminal_reaches_the_shell(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        cx.update(super::bind_keys);
        assert_eq!(
            routed_action(cx, "shift-tab", &["Root", "Terminal"]),
            "terminal::BackTab",
            "Shift+Tab in a terminal must reach the shell, not move focus"
        );
    }

    /// Everywhere else Tab keeps moving focus: the terminal's bindings only
    /// apply inside its own key context.
    #[gpui::test]
    fn tab_outside_a_terminal_still_moves_focus(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        assert_eq!(routed_action(cx, "tab", &["Root", "Session"]), "root::Tab");
        assert_eq!(
            routed_action(cx, "shift-tab", &["Root", "Session"]),
            "root::TabPrev"
        );
    }

    /// A focused terminal's copy and paste keys copy its own selection and
    /// paste to the shell: they outrank the Root's Copy (text selected
    /// elsewhere in the window) and the app's Ctrl+Insert / Shift+Insert for
    /// text fields. Linux keeps Ctrl+V for the shell; Windows gives it its
    /// own action (see `ctrl_v_reaches_a_full_screen_program`).
    #[gpui::test]
    fn clipboard_keys_in_a_focused_terminal_are_its_own(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        cx.update(crate::app::bind_app_shortcuts);
        cx.update(super::bind_keys);
        let (copy, paste): (&[&'static str], &[&'static str]) = if cfg!(target_os = "macos") {
            (&["cmd-c"], &["cmd-v"])
        } else {
            (
                &["ctrl-shift-c", "ctrl-insert"],
                &["ctrl-shift-v", "shift-insert"],
            )
        };
        for &key in copy {
            assert_eq!(
                routed_action(cx, key, &["Root", "Terminal"]),
                "terminal::Copy",
                "{key}"
            );
        }
        for &key in paste {
            assert_eq!(
                routed_action(cx, key, &["Root", "Terminal"]),
                "terminal::Paste",
                "{key}"
            );
        }
        if cfg!(target_os = "linux") {
            assert_eq!(route(cx, "ctrl-v", &["Root", "Terminal"]), None);
        }
    }

    /// On Windows a plain Ctrl+V goes to its own action, which pastes at the
    /// shell prompt and hands a full-screen program its ^V (Vim's block
    /// selection, tmux, less) when the key is pressed; elsewhere it is not
    /// bound and stays the shell's. The other paste keys always paste.
    #[gpui::test]
    fn ctrl_v_reaches_a_full_screen_program(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        cx.update(crate::app::bind_app_shortcuts);
        cx.update(super::bind_keys);
        let ctrl_v = if cfg!(windows) {
            Some("terminal::PasteOrCtrlV")
        } else {
            None
        };
        assert_eq!(route(cx, "ctrl-v", &["Root", "Terminal"]), ctrl_v);
        if !cfg!(target_os = "macos") {
            for key in ["ctrl-shift-v", "shift-insert"] {
                assert_eq!(
                    route(cx, key, &["Root", "Terminal"]),
                    Some("terminal::Paste"),
                    "{key}"
                );
            }
        }
    }

    /// Ctrl+C in a focused terminal always reaches the key handler as the
    /// shell's interrupt. Off macOS the Root binds it to Copy, which would
    /// take it while text is selected elsewhere in the window.
    #[gpui::test]
    fn ctrl_c_in_a_focused_terminal_is_never_copy(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        cx.update(super::bind_keys);
        assert_eq!(route(cx, "ctrl-c", &["Root", "Terminal"]), None);
        assert!(is_interrupt(&Keystroke::parse("ctrl-c").unwrap()));
        if !cfg!(target_os = "macos") {
            assert_eq!(
                route(cx, "ctrl-c", &["Root", "Session"]),
                Some("input::Copy"),
                "outside a terminal Ctrl+C still copies"
            );
        }
    }

    /// AltGr+2 (`@`) and AltGr+E (`€`) are text when the platform flags
    /// them; a Ctrl+Alt chord it does not flag, or Ctrl+W, stays a chord.
    #[test]
    fn altgr_characters_are_text() {
        let ctrl_alt = Modifiers {
            control: true,
            alt: true,
            ..Default::default()
        };
        assert!(altgr_composes(&ks("2", Some("@"), ctrl_alt), true));
        assert!(altgr_composes(&ks("e", Some("€"), ctrl_alt), true));
        assert!(!altgr_composes(&ks("2", Some("@"), ctrl_alt), false));
        let ctrl = Modifiers {
            control: true,
            ..Default::default()
        };
        assert!(!altgr_composes(&ks("w", None, ctrl), false));
        assert!(!altgr_composes(&ks("w", None, ctrl), true));
    }

    /// "Alt / Option is Meta" on, for the test's thread, until dropped.
    struct AltAsMetaOn;

    impl AltAsMetaOn {
        fn new() -> Self {
            set_alt_as_meta(true);
            Self
        }
    }

    impl Drop for AltAsMetaOn {
        fn drop(&mut self) {
            set_alt_as_meta(false);
        }
    }

    /// Configuration › Keyboard › "Alt / Option is Meta": on, no Alt chord
    /// composes on any system, so macOS Option+2 and Windows AltGr+2 reach
    /// the shell as Meta+2 instead of typing `@`. Off (the default), the
    /// platform's compose keys type; Alt is Meta everywhere else.
    #[test]
    fn alt_as_meta_turns_off_the_compose_keys() {
        let ctrl_alt = Modifiers {
            control: true,
            alt: true,
            ..Default::default()
        };
        let altgr = ks("2", Some("@"), ctrl_alt);
        let option = ks("2", Some("@"), alt());
        assert!(altgr_composes(&altgr, true), "off: Windows AltGr types");
        if cfg!(target_os = "macos") {
            assert!(is_text_input(&option), "off: Option composes on macOS");
            assert_eq!(bytes(&option), b"@");
        }
        let _on = AltAsMetaOn::new();
        assert!(!altgr_composes(&altgr, true), "on: AltGr is Meta");
        assert_eq!(bytes(&altgr), b"\x1b\0");
        assert!(!is_text_input(&option), "on: Option is Meta");
        assert_eq!(bytes(&option), b"\x1b2");
        // No Meta form for a non-ASCII base key: the CSI u form, never a
        // composed character.
        let n = ks("ñ", Some("~"), alt());
        assert!(!is_text_input(&n));
        assert_eq!(key_to_bytes(&n, false), None);
        let asked = KeyboardModes::DISAMBIGUATE_ESC_CODES;
        assert_eq!(
            encode(&n, false, asked, KeyPress::Down, true, false),
            "\x1b[241;3u".as_bytes()
        );
        // An Alt chord that already was Meta is the same.
        assert_eq!(bytes(&ks("b", Some("∫"), alt())), b"\x1bb");
    }

    /// With "Alt / Option is Meta" on, the Meta chords keep their forms: the
    /// legacy one, the `CSI u` one a program asked for, and the control
    /// byte with Meta. "Every key as escape codes" gives the same bytes on
    /// and off.
    #[test]
    fn alt_as_meta_keeps_the_meta_chords_forms() {
        let shift_alt = Modifiers {
            alt: true,
            shift: true,
            ..Default::default()
        };
        let ctrl_alt = Modifiers {
            control: true,
            alt: true,
            ..Default::default()
        };
        let two = ks("2", Some("@"), shift_alt);
        let all = KeyboardModes::REPORT_ALL_KEYS_AS_ESC;
        let asked = KeyboardModes::DISAMBIGUATE_ESC_CODES;
        let off = encode(&two, false, all, KeyPress::Down, false, false);
        {
            let _on = AltAsMetaOn::new();
            assert_eq!(bytes(&two), b"\x1b2");
            assert_eq!(key_to_bytes_with(&two, false, true).unwrap(), b"\x1b[50;4u");
            assert_eq!(
                key_to_bytes_with(&ks("2", Some("@"), ctrl_alt), false, true).unwrap(),
                b"\x1b[50;7u"
            );
            assert_eq!(bytes(&ks("q", None, ctrl_alt)), b"\x1b\x11");
            assert_eq!(
                encode(
                    &ks("2", Some("@"), ctrl_alt),
                    false,
                    asked,
                    KeyPress::Down,
                    true,
                    false
                ),
                b"\x1b[50;7u"
            );
            assert_eq!(encode(&two, false, all, KeyPress::Down, false, false), off);
        }
        assert_eq!(off, b"\x1b[50;4u");
        assert_eq!(encode(&two, false, all, KeyPress::Down, false, false), off);
    }

    fn ks(key: &str, key_char: Option<&str>, mods: Modifiers) -> Keystroke {
        Keystroke {
            modifiers: mods,
            key: key.into(),
            key_char: key_char.map(Into::into),
        }
    }

    /// Ctrl+Shift+Backspace is told apart from Ctrl+Backspace when the program
    /// asked: Backspace has no character of its own, and is codepoint 127
    /// (DEL) in the `CSI u` form.
    #[test]
    fn ctrl_shift_backspace_reaches_the_program_apart_from_ctrl_backspace_when_asked() {
        let ctrl_shift = Modifiers {
            control: true,
            shift: true,
            ..Default::default()
        };
        let backspace = ks("backspace", None, ctrl_shift);
        assert_eq!(
            key_to_bytes_with(&backspace, false, true).unwrap(),
            b"\x1b[127;6u"
        );
        assert_eq!(
            key_to_bytes_with(&backspace, false, false).unwrap(),
            b"\x08"
        );
        assert_eq!(
            key_to_bytes_with(&ks("backspace", None, ctrl()), false, true).unwrap(),
            b"\x08",
            "with modifyOtherKeys alone Ctrl+Backspace is its control byte"
        );
        // S4: the kitty protocol's disambiguate flag makes it a `CSI u` report.
        assert_eq!(
            encode(
                &ks("backspace", None, ctrl()),
                false,
                KeyboardModes::DISAMBIGUATE_ESC_CODES,
                KeyPress::Down,
                true,
                false
            ),
            b"\x1b[127;5u"
        );
    }

    fn none() -> Modifiers {
        Modifiers::default()
    }
    fn ctrl() -> Modifiers {
        Modifiers {
            control: true,
            ..Default::default()
        }
    }
    fn alt() -> Modifiers {
        Modifiers {
            alt: true,
            ..Default::default()
        }
    }
    fn shift() -> Modifiers {
        Modifiers {
            shift: true,
            ..Default::default()
        }
    }
    fn bytes(k: &Keystroke) -> Vec<u8> {
        key_to_bytes(k, false).expect("mapped")
    }

    /// PR #1310, round 5: Ctrl+Shift+R is the shell's reverse search with
    /// the Shift told apart when the program asked for it (`CSI u`), and the
    /// bare control byte otherwise; Ctrl+R is the control byte either way.
    #[test]
    fn ctrl_shift_r_reaches_the_program_apart_from_ctrl_r_when_asked() {
        let ctrl_shift = Modifiers {
            control: true,
            shift: true,
            ..Default::default()
        };
        let r = ks("r", None, ctrl_shift);
        assert_eq!(key_to_bytes_with(&r, false, true).unwrap(), b"\x1b[114;6u");
        assert_eq!(key_to_bytes_with(&r, false, false).unwrap(), b"\x12");
        assert_eq!(
            key_to_bytes_with(&ks("r", None, ctrl()), false, true).unwrap(),
            b"\x12",
            "with modifyOtherKeys alone Ctrl+R is its control byte"
        );
        assert_eq!(key_to_bytes_with(&r, false, true).unwrap(), b"\x1b[114;6u");
        // S4: the kitty protocol's disambiguate flag makes Ctrl+R a `CSI u` report.
        assert_eq!(
            encode(
                &ks("r", None, ctrl()),
                false,
                KeyboardModes::DISAMBIGUATE_ESC_CODES,
                KeyPress::Down,
                true,
                false
            ),
            b"\x1b[114;5u"
        );
        // A symbol and a digit follow the same form.
        let ctrl_shift_6 = ks("6", None, ctrl_shift);
        assert_eq!(
            key_to_bytes_with(&ctrl_shift_6, false, true).unwrap(),
            b"\x1b[54;6u"
        );
    }

    #[test]
    fn only_a_bare_ctrl_c_interrupts() {
        assert!(is_interrupt(&ks("c", None, ctrl())));
        let meta = Modifiers {
            control: true,
            alt: true,
            ..Default::default()
        };
        assert!(!is_interrupt(&ks("c", None, meta)));
        let cmd = Modifiers {
            platform: true,
            ..Default::default()
        };
        assert!(!is_interrupt(&ks("c", None, cmd)));
        assert!(!is_interrupt(&ks("d", None, ctrl())));
        assert!(!is_interrupt(&ks("c", Some("c"), none())));
    }

    /// Under Terminal first an app shortcut is the shell's inside a focused
    /// terminal: the pane
    /// covers every context-less binding with a no-op that outranks it there.
    /// The pane's own keys still run, and a `keymap.json` entry binding the
    /// keys again (bound later) keeps its action.
    #[gpui::test]
    fn an_app_shortcut_in_a_focused_terminal_is_the_shells(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        cx.update(|cx| {
            crate::shared::terminal_shortcuts::set(
                gentle_core::terminal_shortcuts::Policy::TerminalFirst,
                cx,
            )
        });
        cx.update(|cx| cx.bind_keys([KeyBinding::new("cmd-shift-j", super::Copy, None)]));
        cx.update(crate::features::terminal::bind_keys);
        assert_eq!(route(cx, "cmd-shift-j", &["Root"]), Some("terminal::Copy"));
        assert_eq!(
            route(cx, "cmd-shift-j", &["Root", "Terminal"]),
            None,
            "an app shortcut must reach the shell in a terminal, not run"
        );
        assert_eq!(
            routed_action(cx, "tab", &["Root", "Terminal"]),
            "terminal::Complete"
        );
        assert_eq!(
            routed_action(
                cx,
                if cfg!(target_os = "macos") {
                    "cmd-v"
                } else {
                    "ctrl-shift-v"
                },
                &["Root", "Terminal"]
            ),
            "terminal::Paste"
        );
        cx.update(|cx| cx.bind_keys([KeyBinding::new("cmd-shift-j", super::Paste, None)]));
        assert_eq!(
            route(cx, "cmd-shift-j", &["Root", "Terminal"]),
            Some("terminal::Paste"),
            "a keymap entry binding the keys again keeps its action"
        );
    }

    /// The cover of the app's shortcuts leaves the terminal's own keys
    /// alone: ⌘C and ⌘V in a focused terminal still copy and paste there.
    #[gpui::test]
    fn the_cover_leaves_the_terminals_clipboard_keys_alone(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        cx.update(crate::app::bind_app_shortcuts);
        cx.update(crate::features::terminal::bind_keys);
        let (copy, paste) = if cfg!(target_os = "macos") {
            ("cmd-c", "cmd-v")
        } else {
            ("ctrl-shift-c", "ctrl-shift-v")
        };
        assert_eq!(
            routed_action(cx, copy, &["Root", "Terminal"]),
            "terminal::Copy"
        );
        assert_eq!(
            routed_action(cx, paste, &["Root", "Terminal"]),
            "terminal::Paste"
        );
    }

    /// Under Terminal first a binding made for the workspace's own context is
    /// covered like a
    /// context-less one, where a terminal owns the keys: in a focused
    /// terminal, and in a terminal pane whose workspace frame has the keyboard
    /// (`terminal_pane`). Alone in the workspace both still run.
    #[gpui::test]
    fn a_workspace_shortcut_is_covered_where_a_terminal_owns_the_keys(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        cx.update(|cx| {
            crate::shared::terminal_shortcuts::set(
                gentle_core::terminal_shortcuts::Policy::TerminalFirst,
                cx,
            )
        });
        cx.update(|cx| {
            cx.bind_keys([
                KeyBinding::new("cmd-shift-u", super::Copy, Some("GentleWorkspace")),
                KeyBinding::new("cmd-shift-j", super::Copy, None),
            ])
        });
        cx.update(crate::app::bind_app_shortcuts);
        cx.update(crate::features::terminal::bind_keys);
        let pane = ["GentleWorkspace", "terminal_pane"];
        let terminal = ["GentleWorkspace", "Terminal"];
        let workspace = ["GentleWorkspace"];
        for contexts in [&pane, &terminal] {
            for key in ["escape", "cmd-shift-u", "cmd-shift-j"] {
                assert_eq!(
                    route(cx, key, contexts),
                    None,
                    "{key} must reach the shell with contexts {contexts:?}"
                );
            }
        }
        assert_eq!(
            routed_action(cx, "escape", &workspace),
            "gentle::CloseOverlay",
            "Esc still closes a screen in the workspace"
        );
        assert_eq!(
            routed_action(cx, "cmd-shift-u", &workspace),
            "terminal::Copy"
        );
        assert_eq!(
            routed_action(cx, "cmd-shift-j", &workspace),
            "terminal::Copy"
        );
    }

    /// Under Terminal first the Shift chords of the app (new terminal tab,
    /// close tab) are covered
    /// like every other context-less binding in a focused terminal: the shell
    /// gets them on every platform, with the key of the platform.
    #[gpui::test]
    fn shift_chords_in_a_focused_terminal_are_the_shells(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        cx.update(|cx| {
            crate::shared::terminal_shortcuts::set(
                gentle_core::terminal_shortcuts::Policy::TerminalFirst,
                cx,
            )
        });
        cx.update(crate::app::bind_app_shortcuts);
        cx.update(crate::features::terminal::bind_keys);
        let (new_terminal_tab, close_tab) = if cfg!(target_os = "macos") {
            ("cmd-shift-t", "cmd-shift-w")
        } else {
            ("ctrl-shift-t", "ctrl-shift-w")
        };
        let terminal = ["GentleWorkspace", "Terminal"];
        let pane = ["GentleWorkspace", "terminal_pane"];
        let workspace = ["GentleWorkspace"];
        for contexts in [&terminal, &pane] {
            for key in [new_terminal_tab, close_tab] {
                assert_eq!(
                    route(cx, key, contexts),
                    None,
                    "{key} must reach the shell with contexts {contexts:?}"
                );
            }
        }
        assert_eq!(
            routed_action(cx, new_terminal_tab, &workspace),
            "gentle::NewTerminalTab"
        );
        assert_eq!(routed_action(cx, close_tab, &workspace), "gentle::CloseTab");
    }

    /// "Shortcuts in terminal" set to App first: a focused terminal no longer
    /// covers the app's shortcuts, so they run there and in a terminal pane
    /// that owns the keys.
    #[gpui::test]
    fn app_first_leaves_the_app_shortcuts_bound_in_a_terminal(cx: &mut TestAppContext) {
        use gentle_core::terminal_shortcuts::Policy;
        cx.update(gpui_kit::init);
        cx.update(|cx| crate::shared::terminal_shortcuts::set(Policy::AppFirst, cx));
        let (new_terminal_tab, close_tab) = if cfg!(target_os = "macos") {
            ("cmd-shift-t", "cmd-shift-w")
        } else {
            ("ctrl-shift-t", "ctrl-shift-w")
        };
        for contexts in [
            &["GentleWorkspace", "Terminal"][..],
            &["GentleWorkspace", "terminal_pane"][..],
        ] {
            assert_eq!(
                route(cx, new_terminal_tab, contexts),
                Some("gentle::NewTerminalTab"),
                "{contexts:?}"
            );
            assert_eq!(
                route(cx, close_tab, contexts),
                Some("gentle::CloseTab"),
                "{contexts:?}"
            );
        }
    }

    /// Configuration › Keyboard › Shortcuts, "In terminal" on, under Terminal
    /// first writes a plain
    /// entry for each key of the action; a context-less entry keeps its action
    /// inside a terminal under Terminal first, on every system, focused or a
    /// pane that owns the keys. With the defaults alone the chord is the
    /// shell's.
    #[gpui::test]
    fn the_in_terminal_toggles_entries_keep_an_action_inside_a_terminal(cx: &mut TestAppContext) {
        let chord = if cfg!(target_os = "macos") {
            "cmd-shift-t"
        } else {
            "ctrl-shift-t"
        };
        cx.update(gpui_kit::init);
        cx.update(|cx| {
            crate::shared::terminal_shortcuts::set(
                gentle_core::terminal_shortcuts::Policy::TerminalFirst,
                cx,
            )
        });
        let user = gentle_core::keymap::parse(&format!(
            r#"{{"bindings":[{{"keys":"{chord}","action":"gentle::NewTerminalTab"}}]}}"#
        ));
        let terminal = &[
            &["GentleWorkspace", "Terminal"][..],
            &["GentleWorkspace", "terminal_pane"][..],
        ];
        cx.update(|cx| crate::app::bind_keys_from(gentle_core::keymap::Keymap::default(), cx));
        for contexts in terminal {
            assert_eq!(route(cx, chord, contexts), None, "defaults in {contexts:?}");
        }
        let messages = cx.update(|cx| crate::app::bind_keys_from(user, cx));
        assert!(messages.is_empty(), "{messages:?}");
        for contexts in terminal {
            assert_eq!(
                route(cx, chord, contexts),
                Some("gentle::NewTerminalTab"),
                "{contexts:?}"
            );
        }
        assert_eq!(
            route(cx, chord, &["GentleWorkspace"]),
            Some("gentle::NewTerminalTab")
        );
    }

    /// The action a sequence routes to with `contexts` applying, if any.
    fn route_sequence(
        cx: &mut TestAppContext,
        keys: &'static [&'static str],
        contexts: &[&str],
    ) -> Option<&'static str> {
        let contexts: Vec<KeyContext> = contexts
            .iter()
            .map(|context| KeyContext::parse(context).unwrap())
            .collect();
        let input: Vec<Keystroke> = keys.iter().map(|k| Keystroke::parse(k).unwrap()).collect();
        let keymap = cx.update(|cx| cx.key_bindings());
        let (route, pending) = keymap.borrow().bindings_for_input(&input, &contexts);
        assert!(!pending);
        route.first().map(|binding| binding.action().name())
    }

    /// The leader starts in a terminal with App first (its sequences run
    /// the app's command there) and never with Terminal first (they are
    /// covered, so their keys reach the shell), in a focused terminal and in
    /// a terminal pane that owns the keys alike.
    #[gpui::test]
    fn the_leader_starts_in_a_terminal_only_with_app_first(cx: &mut TestAppContext) {
        use gentle_core::terminal_shortcuts::Policy;
        cx.update(gpui_kit::init);
        for (policy, in_terminal) in [
            (Policy::AppFirst, Some("gentle::FocusPaneLeft")),
            (Policy::TerminalFirst, None),
        ] {
            cx.update(|cx| crate::shared::terminal_shortcuts::set(policy, cx));
            for contexts in [
                &["GentleWorkspace", "Terminal"][..],
                &["GentleWorkspace", "terminal_pane"][..],
            ] {
                assert_eq!(
                    route_sequence(cx, &["ctrl-space", "h"], contexts),
                    in_terminal,
                    "{policy:?} {contexts:?}"
                );
            }
            assert_eq!(
                route_sequence(cx, &["ctrl-space", "h"], &["GentleWorkspace"]),
                Some("gentle::FocusPaneLeft"),
                "{policy:?}"
            );
        }
    }

    /// With App first, off macOS the chords of the TUI-conflict list still
    /// reach the shell and the others run their action; on macOS the app's
    /// chords are ⌘ chords and all of them run.
    #[gpui::test]
    fn app_first_keeps_the_shell_its_control_chords_off_macos(cx: &mut TestAppContext) {
        use gentle_core::terminal_shortcuts::Policy;
        cx.update(gpui_kit::init);
        cx.update(|cx| crate::shared::terminal_shortcuts::set(Policy::AppFirst, cx));
        let terminal = &["GentleWorkspace", "Terminal"][..];
        if cfg!(target_os = "macos") {
            for (key, action) in [
                ("cmd-k", "gentle::OpenPalette"),
                ("cmd-t", "gentle::NewTab"),
                ("cmd-1", "gentle::ActivateTab1"),
            ] {
                assert_eq!(
                    route(cx, key, terminal),
                    Some(action),
                    "a ⌘ chord is the app's in a terminal on macOS"
                );
            }
        } else {
            for key in ["ctrl-k", "alt-1"] {
                assert_eq!(route(cx, key, terminal), None, "{key} must reach the shell");
            }
            for (key, action) in [
                ("ctrl-shift-t", "gentle::NewTerminalTab"),
                ("ctrl-shift-w", "gentle::CloseTab"),
            ] {
                assert_eq!(route(cx, key, terminal), Some(action), "{key}");
            }
        }
    }

    /// The terminal's own keys run the same with either policy.
    #[gpui::test]
    fn the_terminals_own_keys_run_under_both_policies(cx: &mut TestAppContext) {
        use gentle_core::terminal_shortcuts::Policy;
        cx.update(gpui_kit::init);
        for policy in Policy::ALL {
            cx.update(|cx| crate::shared::terminal_shortcuts::set(policy, cx));
            let (copy, paste) = if cfg!(target_os = "macos") {
                ("cmd-c", "cmd-v")
            } else {
                ("ctrl-shift-c", "ctrl-shift-v")
            };
            let terminal = &["Root", "Terminal"][..];
            assert_eq!(
                routed_action(cx, copy, terminal),
                "terminal::Copy",
                "{policy:?}"
            );
            assert_eq!(
                routed_action(cx, paste, terminal),
                "terminal::Paste",
                "{policy:?}"
            );
            assert_eq!(
                routed_action(cx, "tab", terminal),
                "terminal::Complete",
                "{policy:?}"
            );
        }
    }

    /// This system's example keymap: `cmd` chords on macOS, Ctrl chords on
    /// Windows and Linux, each with the app's own keys for its commands.
    #[cfg(target_os = "macos")]
    const EXAMPLE_KEYMAP: &str = include_str!("../../../../../docs/keymap-example.json");
    #[cfg(not(target_os = "macos"))]
    const EXAMPLE_KEYMAP: &str = include_str!("../../../../../docs/keymap-example-ctrl.json");
    /// `docs/keymap-example.json` (macOS) and `docs/keymap-example-ctrl.json`
    /// (Windows and Linux) keep the app commands a terminal should keep the
    /// app's own bound there too, with the app's own keys for them: every
    /// entry parses without a message and runs its action in a focused
    /// terminal and in a terminal pane that owns the keys.
    #[gpui::test]
    fn the_example_keymap_keeps_its_commands_inside_a_terminal(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let user = gentle_core::keymap::parse(EXAMPLE_KEYMAP);
        assert!(user.errors.is_empty(), "{:?}", user.errors);
        let entries: Vec<(&'static str, &'static str)> = user
            .bindings
            .iter()
            .map(|entry| {
                let action = entry.action.clone().expect("every entry binds an action");
                (
                    &*Box::leak(entry.keys.clone().into_boxed_str()),
                    &*Box::leak(action.into_boxed_str()),
                )
            })
            .collect();
        let messages = cx.update(|cx| crate::app::bind_keys_from(user, cx));
        // The context is what keeps the canvas and text inputs their keys, so
        // every entry gets the reload's notice about a global default.
        let other: Vec<String> = messages
            .iter()
            .filter(|message| !message.contains("is bound globally by default"))
            .cloned()
            .collect();
        assert!(other.is_empty(), "{other:?}");
        let terminal = ["GentleWorkspace", "Terminal"];
        let pane = ["GentleWorkspace", "terminal_pane"];
        for (keys, action) in entries {
            for contexts in [&terminal, &pane] {
                assert_eq!(
                    route(cx, keys, contexts),
                    Some(action),
                    "{keys} must keep its action with contexts {contexts:?}"
                );
            }
        }
    }

    /// Every entry of this system's example file (`cmd` chords on macOS,
    /// Ctrl chords elsewhere) presses a key the app binds to its action by
    /// default here, whatever order the modifiers are written in: off macOS
    /// that is the Ctrl default, which is not always the ⌘ chord with Ctrl.
    #[gpui::test]
    fn the_example_keymap_uses_each_actions_default_keys(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let user = gentle_core::keymap::parse(EXAMPLE_KEYMAP);
        assert!(user.errors.is_empty(), "{:?}", user.errors);
        let live = cx.update(|cx| {
            crate::app::bind_keys_from(gentle_core::keymap::Keymap::default(), cx);
            crate::app::live_keymap(cx)
        });
        assert!(!user.bindings.is_empty());
        for entry in &user.bindings {
            let action = entry
                .action
                .as_deref()
                .expect("every entry binds an action");
            let defaults: Vec<&str> = live
                .defaults
                .iter()
                .filter(|default| default.action == action)
                .map(|default| default.keys.as_str())
                .collect();
            assert!(
                defaults
                    .iter()
                    .any(|keys| gentle_core::keymap::same_keys(keys, &entry.keys)),
                "{} is not a default key of {action} on this system ({defaults:?})",
                entry.keys
            );
        }
    }

    /// A program that asked for nothing gets xterm's legacy forms; what they
    /// cannot say (F13 and up, ⌘ chords, Ctrl with a digit) goes out as the
    /// kitty `CSI u` form instead of being dropped, and a bare modifier is
    /// nothing.
    #[test]
    fn encode_without_flags_is_legacy_and_never_drops() {
        let no_flags = KeyboardModes::empty();
        assert_eq!(
            encode(
                &ks("a", Some("a"), none()),
                false,
                no_flags,
                KeyPress::Down,
                false,
                false
            ),
            b"a"
        );
        assert_eq!(
            encode(
                &ks("c", None, ctrl()),
                false,
                no_flags,
                KeyPress::Down,
                false,
                false
            ),
            [0x03]
        );
        assert_eq!(
            encode(
                &ks("up", None, ctrl()),
                true,
                no_flags,
                KeyPress::Down,
                false,
                false
            ),
            b"\x1b[1;5A"
        );
        assert_eq!(
            encode(
                &ks("f13", None, none()),
                false,
                no_flags,
                KeyPress::Down,
                false,
                false
            ),
            b"\x1b[57376;1u"
        );
        let cmd = Modifiers {
            platform: true,
            ..Default::default()
        };
        assert_eq!(
            encode(
                &ks("r", None, cmd),
                false,
                no_flags,
                KeyPress::Down,
                false,
                false
            ),
            b"\x1b[114;9u"
        );
        assert_eq!(
            encode(
                &ks("1", None, ctrl()),
                false,
                no_flags,
                KeyPress::Down,
                false,
                false
            ),
            b"\x1b[49;5u"
        );
        assert_eq!(
            encode(
                &ks("control", None, ctrl()),
                false,
                no_flags,
                KeyPress::Down,
                false,
                false,
            ),
            b""
        );
        assert_eq!(
            encode(
                &ks("a", None, none()),
                false,
                no_flags,
                KeyPress::Release,
                false,
                false
            ),
            b""
        );
    }

    /// The space bar is a text key too: it repeats as its byte and has no
    /// release under event types alone, and is codepoint 32 with all keys.
    #[test]
    fn space_is_a_text_key() {
        let events = KeyboardModes::REPORT_EVENT_TYPES;
        let all = events | KeyboardModes::REPORT_ALL_KEYS_AS_ESC;
        let space = ks("space", Some(" "), none());
        assert_eq!(
            encode(&space, false, events, KeyPress::Down, false, false),
            b" "
        );
        assert_eq!(
            encode(&space, false, events, KeyPress::Repeat, false, false),
            b" "
        );
        assert_eq!(
            encode(&space, false, events, KeyPress::Release, false, false),
            b""
        );
        assert_eq!(
            encode(
                &ks("space", None, none()),
                false,
                all,
                KeyPress::Down,
                false,
                false
            ),
            b"\x1b[32;1u"
        );
    }

    /// `REPORT_ALL_KEYS_AS_ESC`: text keys too take the `CSI u` form, with
    /// the base key and the modifier bits; `REPORT_ALTERNATE_KEYS` adds the
    /// shifted and base characters.
    #[test]
    fn encode_with_all_keys_reports_text_as_escape_codes() {
        let all = KeyboardModes::REPORT_ALL_KEYS_AS_ESC;
        assert_eq!(
            encode(
                &ks("a", Some("a"), none()),
                false,
                all,
                KeyPress::Down,
                false,
                false
            ),
            b"\x1b[97;1u"
        );
        assert_eq!(
            encode(
                &ks("a", Some("A"), shift()),
                false,
                all,
                KeyPress::Down,
                false,
                false
            ),
            b"\x1b[97;2u"
        );
        assert_eq!(
            encode(
                &ks("a", Some("A"), shift()),
                false,
                all | KeyboardModes::REPORT_ALTERNATE_KEYS,
                KeyPress::Down,
                false,
                false,
            ),
            b"\x1b[97:65:97;2u"
        );
        // Option+B composes `∫` on macOS: that is no shifted key, so the
        // alternate keys are not reported without Shift.
        assert_eq!(
            encode(
                &ks("b", Some("∫"), alt()),
                false,
                all | KeyboardModes::REPORT_ALTERNATE_KEYS,
                KeyPress::Down,
                false,
                false,
            ),
            b"\x1b[98;3u"
        );
        assert_eq!(
            encode(
                &ks("enter", None, none()),
                false,
                all,
                KeyPress::Down,
                false,
                false
            ),
            b"\x1b[13;1u"
        );
        assert_eq!(
            encode(
                &ks("f24", None, alt()),
                false,
                all,
                KeyPress::Down,
                false,
                false
            ),
            b"\x1b[57387;3u"
        );
    }

    /// Alt (Option) chords are told apart the same way when asked: Alt+B and
    /// Shift+Alt+B are two keys, where the legacy Meta prefix differs only in
    /// the letter's case.
    #[test]
    fn alt_chords_are_told_apart_from_the_key_when_asked() {
        let alt_shift = Modifiers {
            alt: true,
            shift: true,
            ..Default::default()
        };
        assert_eq!(
            key_to_bytes_with(&ks("b", None, alt()), false, true).unwrap(),
            b"\x1b[98;3u"
        );
        assert_eq!(
            key_to_bytes_with(&ks("b", None, alt_shift), false, true).unwrap(),
            b"\x1b[98;4u"
        );
        assert_eq!(
            key_to_bytes_with(&ks("b", None, alt()), false, false).unwrap(),
            b"\x1bb"
        );
        assert_eq!(
            encode(
                &ks("b", None, alt()),
                false,
                KeyboardModes::DISAMBIGUATE_ESC_CODES,
                KeyPress::Down,
                true,
                false,
            ),
            b"\x1b[98;3u"
        );
    }

    /// S4: with the kitty protocol's disambiguate flag on, Esc and an
    /// ordinary Ctrl chord are `CSI u` reports, so they are told apart from
    /// text; Ctrl+C keeps its byte, the interrupt every program reads raw.
    /// With no flag, and with `modifyOtherKeys` alone, all three stay legacy.
    #[test]
    fn disambiguate_reports_escape_and_ctrl_chords_as_csi_u() {
        let kitty = KeyboardModes::DISAMBIGUATE_ESC_CODES;
        let no_flags = KeyboardModes::empty();
        let escape = ks("escape", None, none());
        let ctrl_a = ks("a", None, ctrl());
        let ctrl_c = ks("c", None, ctrl());
        assert_eq!(
            encode(&escape, false, kitty, KeyPress::Down, true, false),
            b"\x1b[27u"
        );
        assert_eq!(
            encode(&ctrl_a, false, kitty, KeyPress::Down, true, false),
            b"\x1b[97;5u"
        );
        assert_eq!(
            encode(&ctrl_c, false, kitty, KeyPress::Down, true, false),
            [0x03]
        );
        for (key_stroke, legacy) in [
            (&escape, b"\x1b".to_vec()),
            (&ctrl_a, vec![0x01]),
            (&ctrl_c, vec![0x03]),
        ] {
            assert_eq!(
                encode(key_stroke, false, no_flags, KeyPress::Down, false, false),
                legacy,
                "{:?} with no flags",
                key_stroke.key
            );
            assert_eq!(
                encode(key_stroke, false, kitty, KeyPress::Down, false, false),
                legacy,
                "{:?} with modifyOtherKeys alone",
                key_stroke.key
            );
        }
        // The chords keep their parameters, the alternate keys included.
        let ctrl_shift = Modifiers {
            control: true,
            shift: true,
            ..Default::default()
        };
        assert_eq!(
            encode(
                &ks("r", Some("R"), ctrl_shift),
                false,
                kitty | KeyboardModes::REPORT_ALTERNATE_KEYS,
                KeyPress::Down,
                true,
                false
            ),
            b"\x1b[114:82:114;6u"
        );
        assert_eq!(
            encode(
                &ks("backspace", None, ctrl()),
                false,
                kitty,
                KeyPress::Down,
                true,
                false
            ),
            b"\x1b[127;5u"
        );
        let ctrl_alt = Modifiers {
            control: true,
            alt: true,
            ..Default::default()
        };
        assert_eq!(
            encode(
                &ks("c", None, ctrl_alt),
                false,
                kitty,
                KeyPress::Down,
                true,
                false
            ),
            b"\x1b[99;7u"
        );
        // A release under event types is the same report with its event type.
        assert_eq!(
            encode(
                &ctrl_a,
                false,
                kitty | KeyboardModes::REPORT_EVENT_TYPES,
                KeyPress::Release,
                true,
                false
            ),
            b"\x1b[97;5:3u"
        );
    }

    /// S2: `REPORT_ASSOCIATED_TEXT` carries the text of a plain key as the
    /// third field of the modifiers parameter, for a program that reports
    /// text keys as escape codes; a Ctrl chord, a release, a chord Alt
    /// composes and the flag off give no text field.
    #[test]
    fn associated_text_is_reported_for_a_plain_key() {
        let text = KeyboardModes::REPORT_ASSOCIATED_TEXT;
        let all = KeyboardModes::REPORT_ALL_KEYS_AS_ESC;
        let shift_a = ks("a", Some("A"), shift());
        assert_eq!(
            encode(&shift_a, false, all | text, KeyPress::Down, true, false),
            b"\x1b[97;2;65u"
        );
        assert_eq!(
            encode(
                &ks("a", Some("a"), none()),
                false,
                all | text,
                KeyPress::Down,
                true,
                false
            ),
            b"\x1b[97;1;97u"
        );
        assert_eq!(
            encode(
                &ks("a", None, ctrl()),
                false,
                all | text,
                KeyPress::Down,
                true,
                false
            ),
            b"\x1b[97;5u",
            "a Ctrl chord carries no text"
        );
        assert_eq!(
            encode(
                &shift_a,
                false,
                all | text | KeyboardModes::REPORT_EVENT_TYPES,
                KeyPress::Release,
                true,
                false
            ),
            b"\x1b[97;2:3u",
            "a release carries no text"
        );
        assert_eq!(
            encode(&shift_a, false, all, KeyPress::Down, true, false),
            b"\x1b[97;2u",
            "the flag off: no text"
        );
        assert_eq!(
            encode(
                &ks("b", Some("∫"), alt()),
                false,
                all | text,
                KeyPress::Down,
                true,
                false
            ),
            b"\x1b[98;3u",
            "a chord is not plain text"
        );
    }

    /// The kitty protocol's numbers and forms for the functional keys
    /// (its "Functional key definitions"): the arrows, Home, End, F1, F2 and F4
    /// keep their letter form, never `CSI u`; PageUp, PageDown, Home and End
    /// are 5, 6, 7 and 8.
    #[test]
    fn functional_keys_follow_the_kitty_definitions() {
        let all = KeyboardModes::REPORT_ALL_KEYS_AS_ESC;
        let events = all | KeyboardModes::REPORT_EVENT_TYPES;
        assert_eq!(
            encode(
                &ks("up", None, none()),
                false,
                all,
                KeyPress::Down,
                false,
                false
            ),
            b"\x1b[A"
        );
        assert_eq!(
            encode(
                &ks("left", None, ctrl()),
                true,
                all,
                KeyPress::Down,
                false,
                false
            ),
            b"\x1b[1;5D"
        );
        assert_eq!(
            encode(
                &ks("home", None, none()),
                false,
                events,
                KeyPress::Release,
                false,
                false
            ),
            b"\x1b[1;1:3H"
        );
        assert_eq!(
            encode(
                &ks("f4", None, none()),
                false,
                all,
                KeyPress::Down,
                false,
                false
            ),
            b"\x1b[S"
        );
        assert_eq!(
            encode(
                &ks("pageup", None, none()),
                false,
                all,
                KeyPress::Down,
                false,
                false
            ),
            b"\x1b[5~"
        );
        assert_eq!(
            encode(
                &ks("end", None, none()),
                false,
                all,
                KeyPress::Down,
                false,
                false
            ),
            b"\x1b[F"
        );
        // Without the flags, the legacy forms.
        assert_eq!(
            encode(
                &ks("up", None, none()),
                true,
                KeyboardModes::empty(),
                KeyPress::Down,
                false,
                false,
            ),
            b"\x1bOA"
        );
    }

    /// A ⌘ (Super) chord with Home, End, F1, F2 and F4 keeps its
    /// letter form with the super bit: never dropped, never `CSI u`.
    #[test]
    fn super_chords_with_letter_keys_keep_their_letter_form() {
        let cmd = Modifiers {
            platform: true,
            ..Default::default()
        };
        let no_flags = KeyboardModes::empty();
        assert_eq!(
            encode(
                &ks("end", None, cmd),
                false,
                no_flags,
                KeyPress::Down,
                false,
                false
            ),
            b"\x1b[1;9F"
        );
        assert_eq!(
            encode(
                &ks("home", None, cmd),
                false,
                no_flags,
                KeyPress::Down,
                false,
                false
            ),
            b"\x1b[1;9H"
        );
        assert_eq!(
            encode(
                &ks("f2", None, cmd),
                false,
                no_flags,
                KeyPress::Down,
                false,
                false
            ),
            b"\x1b[1;9Q"
        );
        assert_eq!(
            encode(
                &ks("home", None, cmd),
                true,
                no_flags,
                KeyPress::Down,
                false,
                false
            ),
            b"\x1b[1;9H"
        );
    }

    /// Insert, Delete, PageUp, PageDown and F5–F12 keep their tilde form
    /// whatever the program asked for: their number is not a `CSI u` key
    /// code (5 would read as Ctrl+E).
    #[test]
    fn tilde_keys_keep_their_tilde_form_when_asked() {
        let all = KeyboardModes::REPORT_ALL_KEYS_AS_ESC;
        let events = KeyboardModes::REPORT_EVENT_TYPES;
        assert_eq!(
            encode(
                &ks("pageup", None, none()),
                false,
                all,
                KeyPress::Down,
                false,
                false
            ),
            b"\x1b[5~"
        );
        assert_eq!(
            encode(
                &ks("delete", None, shift()),
                false,
                all,
                KeyPress::Down,
                false,
                false
            ),
            b"\x1b[3;2~"
        );
        assert_eq!(
            encode(
                &ks("f5", None, none()),
                false,
                all,
                KeyPress::Down,
                false,
                false
            ),
            b"\x1b[15~"
        );
        assert_eq!(
            encode(
                &ks("pageup", None, none()),
                false,
                events,
                KeyPress::Release,
                false,
                false,
            ),
            b"\x1b[5;1:3~"
        );
    }

    /// Enter, Tab and Backspace have no release events unless the program
    /// asked for every key as escape codes.
    #[test]
    fn enter_tab_and_backspace_release_only_with_all_keys() {
        let events = KeyboardModes::REPORT_EVENT_TYPES;
        let all = events | KeyboardModes::REPORT_ALL_KEYS_AS_ESC;
        for key in ["enter", "tab", "backspace"] {
            assert_eq!(
                encode(
                    &ks(key, None, none()),
                    false,
                    events,
                    KeyPress::Release,
                    false,
                    false
                ),
                b"",
                "{key}"
            );
        }
        assert_eq!(
            encode(
                &ks("enter", None, none()),
                false,
                all,
                KeyPress::Release,
                false,
                false
            ),
            b"\x1b[13;1:3u"
        );
    }

    /// F3 has no letter form in the kitty protocol (`CSI R` is the cursor
    /// position report), so there F3 is `CSI 13~`; legacy mode keeps
    /// terminfo's `SS3 R`.
    #[test]
    fn f3_keeps_its_tilde_form_when_asked() {
        let cmd = Modifiers {
            platform: true,
            ..Default::default()
        };
        assert_eq!(
            encode(
                &ks("f3", None, none()),
                false,
                KeyboardModes::empty(),
                KeyPress::Down,
                false,
                false,
            ),
            b"\x1bOR"
        );
        assert_eq!(
            encode(
                &ks("f3", None, none()),
                false,
                KeyboardModes::REPORT_ALL_KEYS_AS_ESC,
                KeyPress::Down,
                false,
                false,
            ),
            b"\x1b[13~"
        );
        assert_eq!(
            encode(
                &ks("f3", None, ctrl()),
                false,
                KeyboardModes::REPORT_ALL_KEYS_AS_ESC,
                KeyPress::Down,
                false,
                false,
            ),
            b"\x1b[13;5~"
        );
        assert_eq!(
            encode(
                &ks("f3", None, none()),
                false,
                KeyboardModes::REPORT_EVENT_TYPES,
                KeyPress::Release,
                false,
                false,
            ),
            b"\x1b[13;1:3~"
        );
        assert_eq!(
            encode(
                &ks("f3", None, cmd),
                false,
                KeyboardModes::empty(),
                KeyPress::Down,
                false,
                false,
            ),
            b"\x1b[13;9~"
        );
    }

    /// With event types alone, a key that produces text repeats as its
    /// bytes and has no release.
    #[test]
    fn text_keys_repeat_as_text_and_release_nothing_with_event_types_alone() {
        let events = KeyboardModes::REPORT_EVENT_TYPES;
        for (key, key_char) in [
            ("a", Some("a")),
            ("1", Some("1")),
            ("enter", None),
            ("tab", None),
            ("backspace", None),
        ] {
            let press = bytes(&ks(key, key_char, none()));
            assert_eq!(
                encode(
                    &ks(key, key_char, none()),
                    false,
                    events,
                    KeyPress::Repeat,
                    false,
                    false
                ),
                press,
                "{key} repeat"
            );
            assert_eq!(
                encode(
                    &ks(key, key_char, none()),
                    false,
                    events,
                    KeyPress::Release,
                    false,
                    false
                ),
                b"",
                "{key} release"
            );
        }
        let all = events | KeyboardModes::REPORT_ALL_KEYS_AS_ESC;
        assert_eq!(
            encode(
                &ks("a", Some("a"), none()),
                false,
                all,
                KeyPress::Repeat,
                false,
                false
            ),
            b"\x1b[97;1:2u"
        );
        // A chord is not text: it reports its events.
        assert_eq!(
            encode(
                &ks("c", None, ctrl()),
                false,
                events,
                KeyPress::Release,
                false,
                false
            ),
            b"\x1b[99;5:3u"
        );
    }

    /// `REPORT_EVENT_TYPES`: repeats and releases carry the event type for a
    /// chord, in the `CSI u` form even when its press was a legacy byte, and
    /// a bare modifier travels.
    #[test]
    fn encode_with_event_types_reports_repeats_and_releases() {
        let events = KeyboardModes::REPORT_EVENT_TYPES;
        assert_eq!(
            encode(
                &ks("b", None, ctrl()),
                false,
                events,
                KeyPress::Repeat,
                false,
                false
            ),
            b"\x1b[98;5:2u"
        );
        assert_eq!(
            encode(
                &ks("b", None, ctrl()),
                false,
                events,
                KeyPress::Release,
                false,
                false
            ),
            b"\x1b[98;5:3u"
        );
        assert_eq!(
            encode(
                &ks("c", None, ctrl()),
                false,
                events,
                KeyPress::Down,
                false,
                false
            ),
            [0x03]
        );
        assert_eq!(
            encode(
                &ks("control", None, ctrl()),
                false,
                events,
                KeyPress::Down,
                false,
                false
            ),
            b"\x1b[57442;5u"
        );
        assert_eq!(
            encode(
                &ks("shift", None, none()),
                false,
                events,
                KeyPress::Release,
                false,
                false
            ),
            b"\x1b[57441;1:3u"
        );
    }

    #[test]
    fn printable_text() {
        let a = ks("a", Some("a"), none());
        assert!(is_text_input(&a));
        assert_eq!(bytes(&a), b"a");
        let upper = ks("a", Some("A"), shift());
        assert!(is_text_input(&upper));
        assert_eq!(bytes(&upper), b"A");
        assert_eq!(bytes(&ks("e", Some("é"), none())), "é".as_bytes());
    }

    #[test]
    fn named_keys() {
        assert_eq!(bytes(&ks("enter", None, none())), b"\r");
        assert_eq!(bytes(&ks("backspace", None, none())), b"\x7f");
        assert_eq!(bytes(&ks("backspace", None, alt())), b"\x1b\x7f");
        assert_eq!(bytes(&ks("tab", None, none())), b"\t");
        assert_eq!(bytes(&ks("tab", None, shift())), b"\x1b[Z");
        assert_eq!(bytes(&ks("escape", None, none())), b"\x1b");
        assert_eq!(bytes(&ks("pageup", None, none())), b"\x1b[5~");
        assert_eq!(bytes(&ks("pagedown", None, none())), b"\x1b[6~");
        assert_eq!(bytes(&ks("delete", None, none())), b"\x1b[3~");
        assert_eq!(bytes(&ks("f1", None, none())), b"\x1bOP");
        assert_eq!(bytes(&ks("f5", None, none())), b"\x1b[15~");
        assert!(!is_text_input(&ks("enter", Some("\r"), none())));
    }

    #[test]
    fn cursor_keys_respect_app_cursor_and_modifiers() {
        let up = ks("up", None, none());
        assert_eq!(key_to_bytes(&up, false).unwrap(), b"\x1b[A");
        assert_eq!(key_to_bytes(&up, true).unwrap(), b"\x1bOA");
        assert_eq!(bytes(&ks("home", None, none())), b"\x1b[H");
        assert_eq!(bytes(&ks("end", None, none())), b"\x1b[F");
        assert_eq!(bytes(&ks("left", None, ctrl())), b"\x1b[1;5D");
        assert_eq!(bytes(&ks("right", None, shift())), b"\x1b[1;2C");
        assert_eq!(bytes(&ks("right", None, alt())), b"\x1b[1;3C");
    }

    #[test]
    fn control_chords() {
        let c = ks("c", None, ctrl());
        assert!(!is_text_input(&c));
        assert_eq!(bytes(&c), [0x03]);
        assert_eq!(bytes(&ks("a", None, ctrl())), [0x01]);
        assert_eq!(bytes(&ks("z", None, ctrl())), [0x1a]);
        assert_eq!(bytes(&ks("[", None, ctrl())), [0x1b]);
        assert_eq!(bytes(&ks("space", None, ctrl())), [0x00]);
        assert_eq!(bytes(&ks("backspace", None, ctrl())), [0x08]);
        assert_eq!(key_to_bytes(&ks("1", None, ctrl()), false), None);
    }

    #[test]
    fn alt_is_meta() {
        // Linux/Windows report the base key; macOS reports the composed glyph.
        let b = ks("b", Some("∫"), alt());
        assert!(!is_text_input(&b));
        assert_eq!(bytes(&b), b"\x1bb");
        assert_eq!(bytes(&ks("f", None, alt())), b"\x1bf");
        assert_eq!(
            bytes(&ks(
                "b",
                None,
                Modifiers {
                    alt: true,
                    shift: true,
                    ..Default::default()
                }
            )),
            b"\x1bB"
        );
    }

    #[test]
    fn cmd_chords_are_not_terminal_input() {
        let v = ks(
            "v",
            None,
            Modifiers {
                platform: true,
                ..Default::default()
            },
        );
        assert_eq!(key_to_bytes(&v, false), None);
        assert!(!is_text_input(&v));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn option_composes_ascii_on_macos() {
        // Spanish layout: Option+2 types '@'.
        let at = ks("2", Some("@"), alt());
        assert!(is_text_input(&at));
        assert_eq!(bytes(&at), b"@");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn option_non_ascii_and_dead_keys_compose_on_macos() {
        // Spanish layout: Option+Ñ produces `~` directly or as a dead key
        // (small tilde, empty key_char, or dead key + Option+Space NBSP from
        // GPUI's macOS platform). Every form must yield to NSInputContext instead of
        // sending ESC + UTF-8 `ñ` (`[0x1B, 0xC3, 0xB1]`).
        let direct = ks("ñ", Some("~"), alt());
        assert!(is_text_input(&direct));
        assert_eq!(bytes(&direct), b"~");

        for dead in [
            ks("ñ", Some("˜"), alt()),
            ks("ñ", Some("~\u{00a0}"), alt()),
            ks("ñ", Some("˜\u{00a0}"), alt()),
            ks("ñ", Some(""), alt()),
            ks("ñ", None, alt()),
        ] {
            assert!(is_text_input(&dead), "{dead:?}");
        }
        assert_eq!(
            key_to_bytes(&ks("ñ", Some("~\u{00a0}"), alt()), false),
            None
        );
        assert_eq!(
            key_to_bytes(&ks("ñ", Some("˜\u{00a0}"), alt()), false),
            None
        );
        assert_eq!(key_to_bytes(&ks("ñ", Some(""), alt()), false), None);
        assert_eq!(key_to_bytes(&ks("ñ", None, alt()), false), None);

        // An ASCII key whose Option dead key is flushed with Option+Space NBSP.
        let ascii_dead = ks("4", Some("~\u{00a0}"), alt());
        assert!(is_text_input(&ascii_dead));
        assert_eq!(key_to_bytes(&ascii_dead, false), None);

        // ASCII Meta chords stay Meta.
        let meta_b = ks("b", Some("∫"), alt());
        assert!(!is_text_input(&meta_b));
        assert_eq!(bytes(&meta_b), b"\x1bb");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn option_non_ascii_base_keys_compose_across_layouts_on_macos() {
        // Non-ASCII base keys on non-Spanish layouts (e.g. German Option+ä,
        // French Option+é) follow the same rule as Spanish Option+Ñ: macOS
        // text input composes or delivers them instead of emitting ESC + UTF-8,
        // and an empty/missing key_char yields no raw bytes from key_to_bytes.
        for (base, composed) in [("ä", "æ"), ("é", "ë")] {
            let direct = ks(base, Some(composed), alt());
            assert!(is_text_input(&direct), "{direct:?}");
            assert_eq!(bytes(&direct), composed.as_bytes());

            for empty in [ks(base, Some(""), alt()), ks(base, None, alt())] {
                assert!(is_text_input(&empty), "{empty:?}");
                assert_eq!(key_to_bytes(&empty, false), None);
            }
        }
    }

    fn cmd() -> Modifiers {
        Modifiers {
            platform: true,
            ..Default::default()
        }
    }

    /// ⌘ alone with Backspace, Delete, ← and → is the shell's own line
    /// editing on macOS, and ⌘ alone with ↑ / ↓ a scroll of the scrollback,
    /// with no Kitty flag on and on the main screen; elsewhere, with a flag
    /// on, and on the alternate screen a full-screen program owns (S3), the
    /// chords keep their encoding.
    #[test]
    fn cmd_chords_alone_are_the_shells_own_on_macos() {
        let macos = cfg!(target_os = "macos");
        let all = KeyboardModes::REPORT_ALL_KEYS_AS_ESC;
        let no_flags = KeyboardModes::empty();
        for (key, own, chord) in [
            ("backspace", vec![0x15], b"\x1b[127;9u".to_vec()),
            ("delete", vec![0x0b], b"\x1b[3;9~".to_vec()),
            ("left", vec![0x01], b"\x1b[1;9D".to_vec()),
            ("right", vec![0x05], b"\x1b[1;9C".to_vec()),
            ("up", b"\x1b[1;9A".to_vec(), b"\x1b[1;9A".to_vec()),
            ("down", b"\x1b[1;9B".to_vec(), b"\x1b[1;9B".to_vec()),
        ] {
            let key_stroke = ks(key, None, cmd());
            let scroll = match (key, macos) {
                ("up", true) => Some(ScrollKey::Top),
                ("down", true) => Some(ScrollKey::Bottom),
                _ => None,
            };
            assert_eq!(
                encode(&key_stroke, false, no_flags, KeyPress::Down, false, false),
                if macos { own } else { chord.clone() },
                "{key}"
            );
            assert_eq!(scroll_key(&key_stroke, no_flags), scroll, "{key}");
            assert_eq!(
                encode(&key_stroke, false, no_flags, KeyPress::Down, false, true),
                chord.clone(),
                "{key} on the alternate screen"
            );
            assert_eq!(
                encode(&key_stroke, false, all, KeyPress::Down, false, false),
                chord,
                "{key} with every key as escape codes"
            );
            assert_eq!(scroll_key(&key_stroke, all), None, "{key}");
        }
    }

    /// Shift+Page Up / Page Down scroll the scrollback on every platform
    /// instead of reaching the shell, with no Kitty flag on; the page keys'
    /// other chords keep their bytes, and only ⌘ alone with ↑ / ↓ scrolls.
    #[test]
    fn shift_page_keys_scroll_instead_of_reaching_the_shell() {
        let no_flags = KeyboardModes::empty();
        let all = KeyboardModes::REPORT_ALL_KEYS_AS_ESC;
        for (key, scroll, chord) in [
            ("pageup", ScrollKey::PageUp, b"\x1b[5;2~".to_vec()),
            ("pagedown", ScrollKey::PageDown, b"\x1b[6;2~".to_vec()),
        ] {
            let key_stroke = ks(key, None, shift());
            assert_eq!(scroll_key(&key_stroke, no_flags), Some(scroll), "{key}");
            assert_eq!(
                encode(&key_stroke, false, no_flags, KeyPress::Down, false, false),
                chord,
                "a scroll key keeps its bytes; the pane decides whether to scroll"
            );
            assert_eq!(bytes(&key_stroke), chord, "{key}");
            assert_eq!(
                encode(&key_stroke, false, all, KeyPress::Down, false, false),
                chord,
                "{key} with every key as escape codes"
            );
            assert_eq!(scroll_key(&key_stroke, all), None, "{key}");
        }
        for (key_stroke, chord) in [
            (
                ks(
                    "left",
                    None,
                    Modifiers {
                        platform: true,
                        shift: true,
                        ..Default::default()
                    },
                ),
                b"\x1b[1;10D".to_vec(),
            ),
            (ks("pageup", None, ctrl()), b"\x1b[5;5~".to_vec()),
        ] {
            assert_eq!(scroll_key(&key_stroke, no_flags), None);
            assert_eq!(
                encode(&key_stroke, false, no_flags, KeyPress::Down, false, false),
                chord
            );
        }
        let cmd_shift = Modifiers {
            platform: true,
            shift: true,
            ..Default::default()
        };
        for key_stroke in [
            ks("up", None, cmd_shift),
            ks(
                "up",
                None,
                Modifiers {
                    platform: true,
                    control: true,
                    ..Default::default()
                },
            ),
            ks("pageup", None, alt()),
            ks("pageup", None, none()),
            ks("up", None, none()),
        ] {
            assert_eq!(scroll_key(&key_stroke, no_flags), None, "{key_stroke:?}");
        }
    }

    #[test]
    fn alt_never_emits_esc_plus_non_ascii_utf8() {
        for base in ["ñ", "ä", "é"] {
            assert_eq!(key_to_bytes(&ks(base, None, alt()), false), None);
            assert_eq!(key_to_bytes(&ks(base, Some(""), alt()), false), None);
        }
        assert_eq!(bytes(&ks("b", None, alt())), b"\x1bb");
    }

    /// With the disambiguate flag alone, a Ctrl chord of a functional key
    /// keeps its letter or tilde form, as before the flag: the key's kitty
    /// number is a parameter of that form, not a codepoint for `CSI u`.
    #[test]
    fn disambiguate_alone_keeps_ctrl_functional_keys_in_their_legacy_forms() {
        let kitty = KeyboardModes::DISAMBIGUATE_ESC_CODES;
        for (key, report) in [
            ("home", b"\x1b[1;5H".to_vec()),
            ("pageup", b"\x1b[5;5~".to_vec()),
        ] {
            let key_stroke = ks(key, None, ctrl());
            assert_eq!(
                encode(&key_stroke, false, kitty, KeyPress::Down, true, false),
                report,
                "Ctrl+{key} with the flag alone"
            );
        }
        // An ordinary Ctrl chord is still a `CSI u` report.
        assert_eq!(
            encode(
                &ks("a", None, ctrl()),
                false,
                kitty,
                KeyPress::Down,
                true,
                false
            ),
            b"\x1b[97;5u"
        );
    }

    /// A repeat of a plain key carries its associated text too, with every
    /// key as escape codes; the release alone carries none.
    #[test]
    fn a_repeated_plain_key_reports_its_associated_text() {
        let modes = KeyboardModes::REPORT_ALL_KEYS_AS_ESC
            | KeyboardModes::REPORT_EVENT_TYPES
            | KeyboardModes::REPORT_ASSOCIATED_TEXT;
        let shift_a = ks("a", Some("A"), shift());
        assert_eq!(
            encode(&shift_a, false, modes, KeyPress::Repeat, true, false),
            b"\x1b[97;2:2;65u"
        );
        assert_eq!(
            encode(&shift_a, false, modes, KeyPress::Release, true, false),
            b"\x1b[97;2:3u",
            "a release carries no text"
        );
        assert_eq!(
            encode(
                &ks("a", None, ctrl()),
                false,
                modes,
                KeyPress::Repeat,
                true,
                false
            ),
            b"\x1b[97;5:2u",
            "a Ctrl chord carries no text"
        );
    }

    /// A repeat and a release report the alternate keys too, with every key
    /// as escape codes and the alternate keys asked for: they are part of
    /// the key's encoding, not of its press alone.
    #[test]
    fn repeats_and_releases_report_the_alternate_keys() {
        let modes = KeyboardModes::REPORT_ALL_KEYS_AS_ESC
            | KeyboardModes::REPORT_EVENT_TYPES
            | KeyboardModes::REPORT_ALTERNATE_KEYS
            | KeyboardModes::REPORT_ASSOCIATED_TEXT;
        let shift_a = ks("a", Some("A"), shift());
        assert_eq!(
            encode(&shift_a, false, modes, KeyPress::Down, true, false),
            b"\x1b[97:65:97;2;65u"
        );
        assert_eq!(
            encode(&shift_a, false, modes, KeyPress::Repeat, true, false),
            b"\x1b[97:65:97;2:2;65u"
        );
        assert_eq!(
            encode(&shift_a, false, modes, KeyPress::Release, true, false),
            b"\x1b[97:65:97;2:3u"
        );
        // A chord without Shift has no alternate keys to report.
        assert_eq!(
            encode(
                &ks("a", None, ctrl()),
                false,
                modes,
                KeyPress::Repeat,
                true,
                false
            ),
            b"\x1b[97;5:2u"
        );
    }

    /// With the alternate keys asked for, an Alt chord of a letter reports
    /// the letter's shifted form from the base key, not the glyph Option
    /// composes on macOS (Option+Shift+A, `Å`); a shifted symbol the
    /// platform gives (Shift+Alt+2, `@`) is reported as is, on press, repeat
    /// and release alike.
    #[test]
    fn alt_shift_letters_report_the_base_letters_shifted_alternate() {
        let modes = KeyboardModes::REPORT_ALL_KEYS_AS_ESC
            | KeyboardModes::REPORT_EVENT_TYPES
            | KeyboardModes::REPORT_ALTERNATE_KEYS;
        let alt_shift = Modifiers {
            alt: true,
            shift: true,
            ..Default::default()
        };
        let option_shift_a = ks("a", Some("Å"), alt_shift);
        assert_eq!(
            encode(&option_shift_a, false, modes, KeyPress::Down, true, false),
            b"\x1b[97:65:97;4u"
        );
        assert_eq!(
            encode(&option_shift_a, false, modes, KeyPress::Repeat, true, false),
            b"\x1b[97:65:97;4:2u"
        );
        assert_eq!(
            encode(
                &option_shift_a,
                false,
                modes,
                KeyPress::Release,
                true,
                false
            ),
            b"\x1b[97:65:97;4:3u"
        );
        let alt_shift_2 = ks("2", Some("@"), alt_shift);
        assert_eq!(
            encode(&alt_shift_2, false, modes, KeyPress::Down, true, false),
            b"\x1b[50:64:50;4u"
        );
    }
}
