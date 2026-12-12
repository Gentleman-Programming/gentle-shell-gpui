//! The stop shortcut: the keys bound to "Stop desktop control" in
//! Configuration › Keyboard (Ctrl+Alt+Esc, ⌃⌥⎋ on macOS, until the user
//! changes them) end desktop control from anywhere, whichever app has the
//! keyboard. While a grant is on, a thread reads those keys' state every
//! 50 ms (no hotkey is registered, so no other app loses the shortcut and
//! nothing has to be undone). The keys come from the app's keymap, the one
//! place that stores, validates and reports conflicts for them; a binding
//! the poll can't read (a sequence, a plain key) is shown as unsupported.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::shared::keymap::display_keys as display;
use gentle_core::keymap;
use gentle_core::screen::Chord;
use gentle_core::screen_desktop::End;
use gentle_core::screen_desktop::chord::{self, DEFAULT_STOP, STOP_ACTION};
use gpui_kit::{App, Global};

use crate::shared::language;

const EVERY: Duration = Duration::from_millis(50);

/// The armed watcher's number; 0 when none is.
static ARMED: AtomicU64 = AtomicU64::new(0);
static WATCHERS: AtomicU64 = AtomicU64::new(0);

/// The stop keys as the keymap binds them now, read again whenever it is
/// bound.
struct StopKeys {
    stop: Vec<Chord>,
    /// The first readable binding as Configuration › Keyboard shows it.
    shown: Option<String>,
    /// Whether the keymap binds the action to anything at all.
    bound: bool,
}

impl Global for StopKeys {}

/// Read the stop keys from the keymap just bound; a grant already on
/// watches the new ones from now on.
pub(crate) fn keymap_changed(bindings: &[keymap::DefaultKey], cx: &mut App) {
    // Only keys that work wherever focus is can stop another app's input.
    let mut keys = StopKeys {
        stop: Vec::new(),
        shown: None,
        bound: false,
    };
    // Use the accepted GPUI bindings after unbinds, not the file's raw
    // entries. A later global action on the same chord takes precedence.
    for (index, key) in bindings.iter().enumerate() {
        if key.action != STOP_ACTION
            || key.context.is_some()
            || bindings[index + 1..]
                .iter()
                .any(|later| later.context.is_none() && keymap::same_keys(&later.keys, &key.keys))
        {
            continue;
        }
        keys.bound = true;
        if let Some(chord) = chord::parse_chord(&key.keys)
            && !keys.stop.contains(&chord)
        {
            keys.stop.push(chord);
            keys.shown.get_or_insert_with(|| display(&key.keys));
        }
    }
    cx.set_global(keys);
    if super::active(cx) {
        disarm();
        arm(cx);
        cx.refresh_windows();
    }
}

/// How the stop shortcut reads in the app's text: its keys as Configuration
/// › Keyboard shows them, or the words for none set / not usable from other
/// apps (see [`is_set`]).
pub(super) fn label(cx: &App) -> String {
    match cx.try_global::<StopKeys>() {
        Some(keys) => match (&keys.shown, keys.bound) {
            (Some(shown), _) => shown.clone(),
            (None, true) => language::text(cx, "screen_desktop.stop.unsupported"),
            (None, false) => language::text(cx, "screen_desktop.stop.unset"),
        },
        None => display(DEFAULT_STOP),
    }
}

/// Whether a binding the watcher can read exists: the grant prompt only
/// promises the shortcut when it does.
pub(super) fn is_set(cx: &App) -> bool {
    cx.try_global::<StopKeys>()
        .is_none_or(|keys| keys.shown.is_some())
}

fn chords(cx: &App) -> Vec<Chord> {
    match cx.try_global::<StopKeys>() {
        Some(keys) => keys.stop.clone(),
        None => chord::parse_chord(DEFAULT_STOP).into_iter().collect(),
    }
}

/// Start watching for the shortcut, once per grant.
pub(super) fn arm(cx: &mut App) {
    if ARMED.load(Ordering::SeqCst) != 0 {
        return;
    }
    let chords = chords(cx);
    if chords.is_empty() {
        // Nothing the poll can read is bound: Stop in the title bar and
        // the timeout still end control, and the grant prompt said so.
        return;
    }
    let id = WATCHERS.fetch_add(1, Ordering::SeqCst) + 1;
    ARMED.store(id, Ordering::SeqCst);
    let (pressed, on_pressed) = async_channel::bounded::<()>(1);
    let _ = std::thread::Builder::new()
        .name("desktop-panic".into())
        .spawn(move || {
            let Some(keys) = keys::Keys::open(&chords) else {
                // No keyboard to read (no X11 display): Stop in the title bar
                // and the timeout still end control; a later grant tries again.
                let _ = ARMED.compare_exchange(id, 0, Ordering::SeqCst, Ordering::SeqCst);
                eprintln!("desktop control: the stop shortcut can't read the keyboard");
                return;
            };
            while ARMED.load(Ordering::SeqCst) == id {
                if keys.pressed() {
                    let _ = pressed.send_blocking(());
                    return;
                }
                std::thread::sleep(EVERY);
            }
        });
    cx.spawn(async move |cx| {
        if on_pressed.recv().await.is_ok() {
            cx.update(|cx| {
                // Only the watcher of the grant that is on may end it: one
                // left over from an earlier grant finds its number gone.
                if ARMED
                    .compare_exchange(id, 0, Ordering::SeqCst, Ordering::SeqCst)
                    .is_ok()
                    && super::active(cx)
                {
                    super::end(End::Panic, cx);
                }
            });
        }
    })
    .detach();
}

/// Stop watching: the grant ended.
pub(super) fn disarm() {
    ARMED.store(0, Ordering::SeqCst);
}

#[cfg(test)]
mod tests {
    use gentle_core::keymap;

    use super::{chords, is_set, label};
    use crate::app::bind_keys_from;

    #[gpui::test]
    fn rejected_override_keeps_the_default_stop(cx: &mut gpui_kit::TestAppContext) {
        cx.update(gpui_kit::init);
        cx.update(|cx| {
            let messages = bind_keys_from(
                keymap::parse(
                    r#"{"bindings":[{"keys":"ctrl-alt-escape","action":"gentle::MissingAction"}]}"#,
                ),
                cx,
            );
            assert!(!messages.is_empty());
            assert_eq!(
                chords(cx),
                vec![super::chord::parse_chord(super::DEFAULT_STOP).unwrap()]
            );
            assert_eq!(label(cx), super::display(super::DEFAULT_STOP));
        });
    }

    #[gpui::test]
    fn later_unbind_removes_the_global_stop(cx: &mut gpui_kit::TestAppContext) {
        cx.update(gpui_kit::init);
        cx.update(|cx| {
            bind_keys_from(
                keymap::parse(
                    r#"{"bindings":[
                {"keys":"ctrl-alt-escape","action":null},
                {"keys":"ctrl-alt-k","action":"gentle::StopDesktopControl"},
                {"keys":"ctrl-alt-k","action":null}
            ]}"#,
                ),
                cx,
            );
            assert!(chords(cx).is_empty());
            assert!(!is_set(cx));
        });
    }

    /// The watcher follows the keymap: the default, a user's change, an
    /// unbound action and a binding it can't read each end up in the label
    /// and in the chords it watches.
    #[gpui::test]
    fn the_stop_keys_follow_the_keymap(cx: &mut gpui_kit::TestAppContext) {
        let stop = "gentle::StopDesktopControl";
        cx.update(gpui_kit::init);
        cx.update(|cx| {
            let bind = |file: &str, cx: &mut gpui_kit::App| {
                bind_keys_from(keymap::parse(file), cx);
                (chords(cx).len(), is_set(cx), label(cx))
            };
            assert_eq!(bind("{}", cx), (1, true, super::display("ctrl-alt-escape")));
            let moved = format!(
                r#"{{"bindings":[{{"keys":"ctrl-alt-escape","action":null}},{{"keys":"ctrl-alt-k","action":"{stop}"}}]}}"#
            );
            assert_eq!(bind(&moved, cx), (1, true, super::display("ctrl-alt-k")));
            let none = r#"{"bindings":[{"keys":"ctrl-alt-escape","action":null}]}"#;
            assert_eq!(
                bind(none, cx),
                (0, false, crate::shared::language::text(cx, "screen_desktop.stop.unset"))
            );
            let sequence = format!(
                r#"{{"bindings":[{{"keys":"ctrl-alt-escape","action":null}},{{"keys":"ctrl-space s","action":"{stop}"}}]}}"#
            );
            assert_eq!(
                bind(&sequence, cx),
                (0, false, crate::shared::language::text(cx, "screen_desktop.stop.unsupported"))
            );
        });
    }
}

#[cfg(target_os = "linux")]
mod keys {
    use gentle_core::screen::Chord;
    use x11rb::connection::Connection as _;
    use x11rb::protocol::xproto::ConnectionExt as _;
    use x11rb::rust_connection::RustConnection;

    /// One chord's keycodes: each modifier it needs and its key, any of
    /// the codes of one group counting (left or right Ctrl).
    struct Codes {
        groups: Vec<Vec<u8>>,
    }

    pub struct Keys {
        conn: RustConnection,
        chords: Vec<Codes>,
    }

    impl Keys {
        /// The keycodes of each chord on this keyboard; chords whose keys
        /// it lacks are left out. `None` without an X11 display or when no
        /// chord can be read.
        pub fn open(chords: &[Chord]) -> Option<Self> {
            let (conn, _) = x11rb::connect(None).ok()?;
            let setup = conn.setup();
            let (first, last) = (setup.min_keycode, setup.max_keycode);
            let reply = conn
                .get_keyboard_mapping(first, last - first + 1)
                .ok()?
                .reply()
                .ok()?;
            let per = usize::from(reply.keysyms_per_keycode).max(1);
            let codes = |syms: &[u32]| -> Vec<u8> {
                reply
                    .keysyms
                    .chunks(per)
                    .enumerate()
                    .filter(|(_, row)| row.iter().any(|s| syms.contains(s)))
                    .map(|(i, _)| first + i as u8)
                    .collect()
            };
            let chords: Vec<Codes> = chords
                .iter()
                .filter_map(|chord| {
                    let mut groups = Vec::new();
                    for (needed, syms) in [
                        (chord.modifiers.ctrl, &[0xffe3, 0xffe4][..]),
                        (chord.modifiers.alt, &[0xffe9, 0xffea, 0xfe03][..]),
                        (chord.modifiers.shift, &[0xffe1, 0xffe2][..]),
                        (chord.modifiers.cmd, &[0xffeb, 0xffec][..]),
                    ] {
                        if needed {
                            groups.push(codes(syms));
                        }
                    }
                    groups.push(codes(&[crate::features::screen::keysym(chord.key)]));
                    groups
                        .iter()
                        .all(|g| !g.is_empty())
                        .then_some(Codes { groups })
                })
                .collect();
            (!chords.is_empty()).then_some(Self { conn, chords })
        }

        pub fn pressed(&self) -> bool {
            let Some(map) = self.conn.query_keymap().ok().and_then(|c| c.reply().ok()) else {
                return false;
            };
            let down = |codes: &[u8]| {
                codes
                    .iter()
                    .any(|&k| map.keys[usize::from(k / 8)] & (1 << (k % 8)) != 0)
            };
            self.chords
                .iter()
                .any(|chord| chord.groups.iter().all(|g| down(g)))
        }
    }

    #[cfg(test)]
    mod tests {
        use super::Keys;
        use crate::features::screen::keysym;
        use gentle_core::screen::Key;
        use gentle_core::screen_desktop::chord::{DEFAULT_STOP, parse_chord};

        #[test]
        fn key_names_have_keysyms() {
            assert_eq!(keysym(Key::Escape), 0xff1b);
            assert_eq!(keysym(Key::Char('a')), 0x61);
            assert_eq!(keysym(Key::F(12)), 0xffc9);
        }

        // Reads the keyboard only; without an X11 display there is nothing to read.
        #[test]
        fn the_shortcut_keys_are_found_and_read_as_up() {
            let chord = parse_chord(DEFAULT_STOP).unwrap();
            let Some(keys) = Keys::open(&[chord]) else {
                return;
            };
            assert!(!keys.pressed());
        }
    }
}

#[cfg(windows)]
mod keys {
    use gentle_core::screen::Chord;
    use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;

    /// Each chord as the virtual keys it needs, any of a group counting.
    pub struct Keys(Vec<Vec<Vec<i32>>>);

    impl Keys {
        pub fn open(chords: &[Chord]) -> Option<Self> {
            let chords: Vec<_> = chords
                .iter()
                .filter_map(|chord| {
                    let mut groups = Vec::new();
                    for (needed, codes) in [
                        (chord.modifiers.ctrl, vec![0x11]),
                        (chord.modifiers.alt, vec![0x12]),
                        (chord.modifiers.shift, vec![0x10]),
                        (chord.modifiers.cmd, vec![0x5B, 0x5C]),
                    ] {
                        if needed {
                            groups.push(codes);
                        }
                    }
                    groups.push(vec![crate::features::screen::keycode(chord.key)?]);
                    Some(groups)
                })
                .collect();
            (!chords.is_empty()).then_some(Self(chords))
        }

        pub fn pressed(&self) -> bool {
            let down = |vk: &i32| unsafe { GetAsyncKeyState(*vk) } < 0;
            self.0
                .iter()
                .any(|chord| chord.iter().all(|group| group.iter().any(down)))
        }
    }
}

#[cfg(target_os = "macos")]
mod keys {
    use gentle_core::screen::Chord;

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventSourceKeyState(state: i32, key: u16) -> bool;
    }

    /// `kCGEventSourceStateHIDSystemState`: the keys as the hardware has them.
    const HID: i32 = 1;

    /// Each chord as the key codes it needs, any of a group counting.
    pub struct Keys(Vec<Vec<Vec<u16>>>);

    impl Keys {
        pub fn open(chords: &[Chord]) -> Option<Self> {
            let chords: Vec<_> = chords
                .iter()
                .filter_map(|chord| {
                    let mut groups = Vec::new();
                    // Control, Option, Shift, Command (left and right).
                    for (needed, codes) in [
                        (chord.modifiers.ctrl, vec![0x3B, 0x3E]),
                        (chord.modifiers.alt, vec![0x3A, 0x3D]),
                        (chord.modifiers.shift, vec![0x38, 0x3C]),
                        (chord.modifiers.cmd, vec![0x37, 0x36]),
                    ] {
                        if needed {
                            groups.push(codes);
                        }
                    }
                    groups.push(vec![crate::features::screen::keycode(chord.key)?]);
                    Some(groups)
                })
                .collect();
            (!chords.is_empty()).then_some(Self(chords))
        }

        pub fn pressed(&self) -> bool {
            let down = |k: &u16| unsafe { CGEventSourceKeyState(HID, *k) };
            self.0
                .iter()
                .any(|chord| chord.iter().all(|group| group.iter().any(down)))
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod keys {
    use gentle_core::screen::Chord;

    pub struct Keys;

    impl Keys {
        pub fn open(_: &[Chord]) -> Option<Self> {
            None
        }

        pub fn pressed(&self) -> bool {
            false
        }
    }
}
