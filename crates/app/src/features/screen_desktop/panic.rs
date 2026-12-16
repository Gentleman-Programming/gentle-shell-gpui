//! The stop shortcut: the keys bound to "Stop desktop control" in
//! Configuration › Keyboard (Ctrl+Alt+Esc, ⌃⌥⎋ on macOS, until the user
//! changes them) end desktop control from anywhere, whichever app has the
//! keyboard. While a grant is on they are registered for key-press events:
//! macOS as a Carbon hot key (`RegisterEventHotKey`, which needs no
//! permission), Windows as a `RegisterHotKey` hot key on a thread of its own
//! and X11 as a passive key grab on every screen's root window. The keys come
//! from the app's keymap, the one place that stores, validates and reports
//! conflicts for them; a binding that can't be watched (a sequence, a plain
//! key) is shown as unsupported. Nothing is registered before a grant: another
//! app can take a chord between a check and Allow, so the grant prompt only
//! names the bound chord (never under Wayland, where a grab can't see keys a
//! Wayland app gets). Once the grant is on, the strip shows a chord only when
//! the watcher registered it, and says so when registering failed (Stop in the
//! title bar still ends control).

use std::sync::atomic::{AtomicU64, Ordering};

use crate::shared::keymap::display_keys as display;
use gentle_core::keymap;
use gentle_core::screen::Chord;
use gentle_core::screen_desktop::End;
use gentle_core::screen_desktop::chord::{self, DEFAULT_STOP, STOP_ACTION};
use gpui_kit::{App, Global};

use crate::shared::language;

/// The armed watcher's number; 0 when none is.
static ARMED: AtomicU64 = AtomicU64::new(0);
static WATCHERS: AtomicU64 = AtomicU64::new(0);

/// The stop keys as the keymap binds them now, read again whenever it is
/// bound.
struct StopKeys {
    stop: Vec<Chord>,
    /// Each of `stop` as Configuration › Keyboard shows it.
    names: Vec<String>,
    /// The indices in `stop` the watcher registered while a grant is on
    /// (empty when it registered none); `None` when no grant tried.
    armed: Option<Vec<usize>>,
    /// Whether the keymap binds the action to anything at all.
    bound: bool,
    /// Whether the armed watcher can be counted on, so the app shows its keys.
    promised: bool,
}

impl Global for StopKeys {}

/// Read the stop keys from the keymap just bound; a grant already on
/// watches the new ones from now on.
pub(crate) fn keymap_changed(bindings: &[keymap::DefaultKey], cx: &mut App) {
    // Only keys that work wherever focus is can stop another app's input.
    let mut keys = StopKeys {
        stop: Vec::new(),
        names: Vec::new(),
        armed: None,
        bound: false,
        promised: false,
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
            keys.names.push(display(&key.keys));
        }
    }
    cx.set_global(keys);
    if super::active(cx) {
        disarm(cx);
        arm(cx);
        cx.refresh_windows();
    }
}

/// The name to show of `names`: the first whose index is in `armed` (the
/// chords the watcher registered), else the first bound one.
fn shown<'a>(names: &'a [String], armed: &[usize]) -> Option<&'a String> {
    armed
        .iter()
        .find_map(|&index| names.get(index))
        .or(names.first())
}

/// How the stop shortcut reads in the app's text: the chord the watcher
/// registered for the grant on (before one, the first bound) as
/// Configuration › Keyboard shows it, or the words for none set / not usable
/// from other apps (see [`is_set`]).
pub(super) fn label(cx: &App) -> String {
    match cx.try_global::<StopKeys>() {
        Some(keys) => match shown(&keys.names, keys.armed.as_deref().unwrap_or_default()) {
            Some(shown) => shown.clone(),
            None if keys.bound => language::text(cx, "screen_desktop.stop.unsupported"),
            None => language::text(cx, "screen_desktop.stop.unset"),
        },
        None => display(DEFAULT_STOP),
    }
}

/// Whether a binding the watcher can read exists.
pub(super) fn is_set(cx: &App) -> bool {
    cx.try_global::<StopKeys>()
        .is_none_or(|keys| !keys.stop.is_empty())
}

/// Whether the grant prompt may name the shortcut: a readable binding exists
/// and this system can watch it from other apps. Nothing is registered to
/// decide it, so it says the chord may be taken; the strip says what armed.
pub(super) fn will_work(cx: &App) -> bool {
    is_set(cx) && keys::reliable()
}

/// Whether the shortcut is watched now and can be counted on: the on-screen
/// strip shows its keys only then.
pub(super) fn promised(cx: &App) -> bool {
    cx.try_global::<StopKeys>()
        .is_some_and(|keys| keys.promised)
}

fn set_promised(promised: bool, cx: &mut App) {
    if cx.has_global::<StopKeys>() {
        cx.global_mut::<StopKeys>().promised = promised;
    }
}

fn set_armed(armed: Option<Vec<usize>>, cx: &mut App) {
    if cx.has_global::<StopKeys>() {
        cx.global_mut::<StopKeys>().armed = armed;
    }
}

#[cfg(test)]
pub(super) fn promise_for_test(promised: bool, cx: &mut App) {
    set_promised(promised, cx);
}

/// What the strip says instead of the keys when they aren't [`promised`].
pub(super) fn not_promised(cx: &App) -> String {
    if is_set(cx) {
        language::text(cx, "screen_desktop.stop.unsupported")
    } else {
        label(cx)
    }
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
        // Nothing the watcher can read is bound: Stop in the title bar and
        // the timeout still end control, and the grant prompt said so.
        return;
    }
    let id = WATCHERS.fetch_add(1, Ordering::SeqCst) + 1;
    ARMED.store(id, Ordering::SeqCst);
    let (pressed, on_pressed) = async_channel::bounded::<()>(1);
    let Some(armed) = keys::watch(&chords, pressed) else {
        // Nothing can watch the keys (no X11 display, a hot key another app
        // holds): Stop in the title bar and the timeout still end control,
        // the strip says the shortcut doesn't work, and a later grant tries
        // again.
        let _ = ARMED.compare_exchange(id, 0, Ordering::SeqCst, Ordering::SeqCst);
        set_armed(Some(Vec::new()), cx);
        set_promised(false, cx);
        return;
    };
    set_armed(Some(armed), cx);
    set_promised(keys::reliable(), cx);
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
pub(super) fn disarm(cx: &mut App) {
    ARMED.store(0, Ordering::SeqCst);
    set_armed(None, cx);
    set_promised(false, cx);
    keys::unwatch();
}

#[cfg(test)]
mod tests {
    use gentle_core::keymap;

    use super::{StopKeys, chords, is_set, label, shown};
    use crate::app::bind_keys_from;

    /// The shown chord is the first one armed (or that can be), never one
    /// the watcher dropped; with none usable it is the first bound.
    #[test]
    fn the_shown_chord_is_one_that_is_armed() {
        let names = ["super-k".to_string(), "ctrl-alt-k".to_string()];
        assert_eq!(shown(&names, &[1]), Some(&names[1]));
        assert_eq!(shown(&names, &[0, 1]), Some(&names[0]));
        assert_eq!(shown(&names, &[]), Some(&names[0]));
        assert_eq!(shown(&[], &[]), None);
    }

    /// A Super chord the watcher couldn't arm isn't the label once the
    /// one after it is armed.
    #[gpui::test]
    fn the_label_names_the_armed_chord(cx: &mut gpui_kit::TestAppContext) {
        cx.update(gpui_kit::init);
        cx.update(|cx| {
            bind_keys_from(
                keymap::parse(
                    r#"{"bindings":[
                {"keys":"ctrl-alt-escape","action":null},
                {"keys":"super-k","action":"gentle::StopDesktopControl"},
                {"keys":"ctrl-alt-k","action":"gentle::StopDesktopControl"}
            ]}"#,
                ),
                cx,
            );
            assert_eq!(chords(cx).len(), 2);
            cx.global_mut::<StopKeys>().armed = Some(vec![1]);
            assert_eq!(label(cx), super::display("ctrl-alt-k"));
        });
    }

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
    //! A passive grab of each chord on every screen's root window: the X
    //! server sends the press to this app whichever X11 window, under any
    //! root, has the keyboard. A thread of its own waits for those events on
    //! its own connection.

    use std::sync::{Arc, Mutex};
    use std::thread::JoinHandle;

    use gentle_core::screen::Chord;
    use x11rb::connection::Connection as _;
    use x11rb::protocol::Event;
    use x11rb::protocol::xproto::{
        AtomEnum, ClientMessageEvent, ConnectionExt as _, CreateWindowAux, EventMask, Grab,
        GrabMode, ModMask, Window, WindowClass,
    };
    use x11rb::rust_connection::RustConnection;

    use crate::features::screen::keysym;

    const SHIFT: u16 = 1;
    const LOCK: u16 = 2;
    const CONTROL: u16 = 4;
    const ALT: [u32; 4] = [0xffe9, 0xffea, 0xffe7, 0xffe8];
    const SUPER: [u32; 2] = [0xffeb, 0xffec];
    const NUM_LOCK: u32 = 0xff7f;

    /// The keyboard as X11 maps it: each keycode's keysyms from `first`,
    /// `per` a code, and the keycodes each of the eight modifiers holds.
    pub(super) struct Board {
        pub(super) first: u8,
        pub(super) per: usize,
        pub(super) keysyms: Vec<u32>,
        pub(super) modifiers: Vec<u8>,
    }

    impl Board {
        fn read(conn: &RustConnection) -> Option<Self> {
            let setup = conn.setup();
            let (first, last) = (setup.min_keycode, setup.max_keycode);
            let keyboard = conn
                .get_keyboard_mapping(first, last - first + 1)
                .ok()?
                .reply()
                .ok()?;
            let modifiers = conn.get_modifier_mapping().ok()?.reply().ok()?;
            Some(Self {
                first,
                per: usize::from(keyboard.keysyms_per_keycode).max(1),
                keysyms: keyboard.keysyms,
                modifiers: modifiers.keycodes,
            })
        }

        /// The keycodes that type any of `syms`.
        fn codes(&self, syms: &[u32]) -> Vec<u8> {
            self.keysyms
                .chunks(self.per)
                .enumerate()
                .filter(|(_, row)| row.iter().any(|s| syms.contains(s)))
                .map(|(i, _)| self.first + i as u8)
                .collect()
        }

        /// The mask bit of the modifier holding a key that types any of
        /// `syms`; `None` when none does.
        fn mask(&self, syms: &[u32]) -> Option<u16> {
            let codes = self.codes(syms);
            let per = self.modifiers.len() / 8;
            if per == 0 {
                return None;
            }
            self.modifiers
                .chunks(per)
                .position(|held| held.iter().any(|c| *c != 0 && codes.contains(c)))
                .map(|bit| 1 << bit)
        }

        /// Each (keycode, modifiers) to grab so `chord` arrives with CapsLock
        /// and NumLock on or off; `None` when this keyboard lacks its key or
        /// a modifier it needs.
        pub(super) fn grabs(&self, chord: &Chord) -> Option<Vec<(u8, u16)>> {
            let Chord { modifiers: m, key } = *chord;
            let mut mask = 0;
            if m.shift {
                mask |= SHIFT;
            }
            if m.ctrl {
                mask |= CONTROL;
            }
            if m.alt {
                mask |= self.mask(&ALT)?;
            }
            if m.cmd {
                mask |= self.mask(&SUPER)?;
            }
            let keys = self.codes(&[keysym(key)]);
            if keys.is_empty() {
                return None;
            }
            let num = self.mask(&[NUM_LOCK]).unwrap_or(0);
            let mut locks = vec![0, LOCK, num, LOCK | num];
            locks.sort_unstable();
            locks.dedup();
            Some(
                keys.iter()
                    .flat_map(|&key| locks.iter().map(move |&lock| (key, mask | lock)))
                    .collect(),
            )
        }
    }

    /// Grab each chord on every root in `roots`, every variant of it on all
    /// of them or none; the indices of the chords grabbed.
    fn grab(conn: &RustConnection, roots: &[Window], chords: &[Chord]) -> Vec<usize> {
        let Some(board) = Board::read(conn) else {
            return Vec::new();
        };
        let mut held: Vec<(Window, u8, u16)> = Vec::new();
        let mut armed = Vec::new();
        for (index, chord) in chords.iter().enumerate() {
            let Some(grabs) = board.grabs(chord) else {
                continue;
            };
            let mut new = Vec::new();
            // Checked one by one: a key another client holds fails here.
            let all = roots
                .iter()
                .flat_map(|&root| grabs.iter().map(move |&(key, mods)| (root, key, mods)))
                .filter(|grab| !held.contains(grab))
                .all(|(root, key, mods)| {
                    let done = conn
                        .grab_key(
                            false,
                            root,
                            ModMask::from(mods),
                            key,
                            GrabMode::ASYNC,
                            GrabMode::ASYNC,
                        )
                        .is_ok_and(|cookie| cookie.check().is_ok());
                    if done {
                        new.push((root, key, mods));
                    }
                    done
                });
            if all {
                held.extend(new);
                armed.push(index);
            } else {
                for (root, key, mods) in new {
                    let _ = conn.ungrab_key(key, root, ModMask::from(mods));
                }
            }
        }
        let _ = conn.flush();
        armed
    }

    /// Give back every grab of this connection on `roots`, waiting until the
    /// server has, so a new watcher finds the keys free.
    fn ungrab_all(conn: &RustConnection, roots: &[Window]) {
        for &root in roots {
            let _ = conn
                .ungrab_key(Grab::ANY, root, ModMask::ANY)
                .map(|cookie| cookie.check());
        }
    }

    /// Under Wayland a grab only sees keys while an X11 window has the
    /// keyboard, never while a Wayland app does: it is a help there, not a
    /// promise.
    pub fn reliable() -> bool {
        std::env::var_os("WAYLAND_DISPLAY").is_none_or(|display| display.is_empty())
    }

    /// The grabbing connection, the roots it grabbed on, the window whose
    /// message ends its thread, and that thread.
    struct Watcher {
        conn: Arc<RustConnection>,
        roots: Vec<Window>,
        wake: Window,
        thread: JoinHandle<()>,
    }

    static WATCH: Mutex<Option<Watcher>> = Mutex::new(None);

    pub fn watch(chords: &[Chord], pressed: async_channel::Sender<()>) -> Option<Vec<usize>> {
        unwatch();
        let mut slot = WATCH.lock().ok()?;
        let (conn, screen) = x11rb::connect(None).ok()?;
        let root = conn.setup().roots[screen].root;
        let roots: Vec<Window> = conn.setup().roots.iter().map(|s| s.root).collect();
        // Failing from here on drops the connection, and its grabs with it.
        let armed = grab(&conn, &roots, chords);
        if armed.is_empty() {
            return None;
        }
        let wake = conn.generate_id().ok()?;
        conn.create_window(
            0,
            wake,
            root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_ONLY,
            0,
            &CreateWindowAux::new(),
        )
        .ok()?
        .check()
        .ok()?;
        let conn = Arc::new(conn);
        let events = Arc::clone(&conn);
        let thread = std::thread::Builder::new()
            .name("desktop-panic".into())
            .spawn(move || {
                // The grabbed keys are the only key events this connection gets.
                while let Ok(event) = events.wait_for_event() {
                    match event {
                        Event::KeyPress(_) => {
                            let _ = pressed.try_send(());
                        }
                        Event::ClientMessage(message) if message.window == wake => return,
                        _ => {}
                    }
                }
            })
            .ok()?;
        *slot = Some(Watcher {
            conn,
            roots,
            wake,
            thread,
        });
        Some(armed)
    }

    /// Give the keys back and end the watching thread.
    pub fn unwatch() {
        let Some(watcher) = WATCH.lock().ok().and_then(|mut slot| slot.take()) else {
            return;
        };
        ungrab_all(&watcher.conn, &watcher.roots);
        let wake = ClientMessageEvent::new(32, watcher.wake, AtomEnum::NONE, [0u32; 5]);
        // Sent with no mask, it reaches only the window's own connection.
        let woken = watcher
            .conn
            .send_event(false, watcher.wake, EventMask::NO_EVENT, wake)
            .is_ok()
            && watcher.conn.flush().is_ok();
        // Unwoken, the thread still ends when its connection breaks; waiting
        // for it then could hang.
        if woken {
            let _ = watcher.thread.join();
        }
    }

    #[cfg(test)]
    mod tests {
        use super::{Board, Chord, GrabMode, ModMask, RustConnection, Window, watch};
        use crate::features::screen::keysym;
        use gentle_core::screen::Key;
        use gentle_core::screen_desktop::chord::{DEFAULT_STOP, parse_chord};
        use x11rb::connection::Connection as _;
        use x11rb::protocol::xproto::ConnectionExt as _;

        /// Escape at 9, Control_L at 37, Alt_L at 64, k at 45, Num_Lock at
        /// 77, Super_L at 133; Control, Mod1 (Alt), Mod2 (NumLock) and, with
        /// `with_super`, Mod4 hold them.
        fn board(with_super: bool, with_num_lock: bool) -> Board {
            let first = 8u8;
            let mut keysyms = vec![0u32; 140 - 8];
            for (code, sym) in [
                (9, 0xff1b),
                (37, 0xffe3),
                (64, 0xffe9),
                (45, 0x6b),
                (77, 0xff7f),
                (133, 0xffeb),
            ] {
                keysyms[code - 8] = sym;
            }
            let mut modifiers = vec![0u8; 8];
            modifiers[2] = 37;
            modifiers[3] = 64;
            if with_num_lock {
                modifiers[4] = 77;
            }
            if with_super {
                modifiers[6] = 133;
            }
            Board {
                first,
                per: 1,
                keysyms,
                modifiers,
            }
        }

        /// Ctrl+Alt+Esc is grabbed as Control|Mod1 with CapsLock and NumLock
        /// on or off; without NumLock only CapsLock varies.
        #[test]
        fn the_default_grabs_every_lock_variant() {
            let chord = parse_chord(DEFAULT_STOP).unwrap();
            let (control_alt, lock, num) = (4 | 8, 2, 16);
            assert_eq!(
                board(true, true).grabs(&chord),
                Some(vec![
                    (9, control_alt),
                    (9, control_alt | lock),
                    (9, control_alt | num),
                    (9, control_alt | lock | num),
                ])
            );
            assert_eq!(
                board(true, false).grabs(&chord),
                Some(vec![(9, control_alt), (9, control_alt | lock)])
            );
        }

        /// A Super chord on a keyboard with no Super modifier can't be grabbed.
        #[test]
        fn a_chord_whose_modifier_is_missing_is_not_grabbed() {
            let chord = parse_chord("super-k").unwrap();
            assert_eq!(board(false, false).grabs(&chord), None);
            assert_eq!(
                board(true, false).grabs(&chord),
                Some(vec![(45, 64), (45, 64 | 2)])
            );
        }

        /// One grab `hold` tried: the root, keycode and modifiers, and
        /// whether it was free to grab.
        type Tried = ((Window, u8, u16), bool);

        /// Tries every variant of `chord` (each CapsLock and NumLock state)
        /// on each screen's root for `conn`, every one even after one fails:
        /// whether each was free to grab; `None` when this keyboard lacks the
        /// chord's key or a modifier it needs.
        fn hold(conn: &RustConnection, chord: &Chord) -> Option<Vec<Tried>> {
            let board = Board::read(conn)?;
            let grabs = board.grabs(chord)?;
            let held = conn
                .setup()
                .roots
                .iter()
                .flat_map(|screen| grabs.iter().map(|&(key, mods)| (screen.root, key, mods)))
                .map(|(root, key, mods)| {
                    let free = conn
                        .grab_key(
                            false,
                            root,
                            ModMask::from(mods),
                            key,
                            GrabMode::ASYNC,
                            GrabMode::ASYNC,
                        )
                        .is_ok_and(|cookie| cookie.check().is_ok());
                    ((root, key, mods), free)
                })
                .collect();
            Some(held)
        }

        /// Whether `held` (from `hold`) took every variant on every root.
        fn all_free(held: Option<Vec<Tried>>) -> bool {
            held.is_some_and(|held| held.iter().all(|&(_, free)| free))
        }

        // These grab on the real display when there is one.
        /// Before a grant the dialog's promise doesn't come from asking the
        /// system: a chord another client holds now (and might give back
        /// before Allow, or the reverse) is still the one named.
        #[gpui::test]
        fn before_a_grant_nothing_is_registered_to_decide(cx: &mut gpui_kit::TestAppContext) {
            // With a display, another client holds the chord; without one,
            // nothing could register it either. A display where the chord
            // is taken already, or can't be typed, can't set this up.
            let other = x11rb::connect(None).ok().map(|(other, _)| other);
            if let Some(other) = &other
                && !all_free(hold(other, &parse_chord("ctrl-alt-shift-j").unwrap()))
            {
                return;
            }
            cx.update(gpui_kit::init);
            cx.update(|cx| {
                crate::app::bind_keys_from(
                    gentle_core::keymap::parse(
                        r#"{"bindings":[
                {"keys":"ctrl-alt-escape","action":null},
                {"keys":"ctrl-alt-shift-j","action":"gentle::StopDesktopControl"}
            ]}"#,
                    ),
                    cx,
                );
                assert_eq!(super::super::will_work(cx), super::reliable());
                assert_eq!(
                    super::super::label(cx),
                    super::super::display("ctrl-alt-shift-j")
                );
            });
        }

        /// The watcher holds its chord on every X screen, so a window
        /// focused under any root can't receive it instead.
        #[test]
        fn the_watcher_holds_the_chord_on_every_screen() {
            let Ok((other, _)) = x11rb::connect(None) else {
                return;
            };
            let chord = parse_chord("ctrl-alt-shift-h").unwrap();
            // A display where the chord is taken already, or can't be typed,
            // can't show it: skipped. The probe's grabs go back first.
            let free_before = all_free(hold(&other, &chord));
            let roots: Vec<_> = other.setup().roots.iter().map(|s| s.root).collect();
            super::ungrab_all(&other, &roots);
            if !free_before {
                return;
            }
            let (pressed, _on_pressed) = async_channel::bounded(1);
            let armed = watch(std::slice::from_ref(&chord), pressed);
            let tried = hold(&other, &chord).expect("the keyboard typed it above");
            super::unwatch();
            drop(other);
            assert_eq!(armed, Some(vec![0]));
            // Every lock variant on every root, not just the first of each.
            let free: Vec<_> = tried.iter().filter(|(_, free)| *free).collect();
            assert!(free.is_empty(), "variants left free: {free:?}");
            // Each given back on every root once unwatched.
            let (again, _) = x11rb::connect(None).unwrap();
            let tried = hold(&again, &chord).expect("the keyboard typed it above");
            let taken: Vec<_> = tried.iter().filter(|(_, free)| !*free).collect();
            assert!(taken.is_empty(), "variants still held: {taken:?}");
        }

        #[test]
        fn key_names_have_keysyms() {
            assert_eq!(keysym(Key::Escape), 0xff1b);
            assert_eq!(keysym(Key::Char('a')), 0x61);
            assert_eq!(keysym(Key::F(12)), 0xffc9);
        }
    }
}

#[cfg(windows)]
mod keys {
    //! `RegisterHotKey` hot keys owned by a thread of their own, whose
    //! message loop receives `WM_HOTKEY` whichever app has the keyboard.

    use std::sync::Mutex;
    use std::thread::JoinHandle;

    use gentle_core::screen::Chord;
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey,
        UnregisterHotKey,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetMessageW, MSG, PM_NOREMOVE, PeekMessageW, PostThreadMessageW, WM_HOTKEY, WM_QUIT,
    };

    /// The hot-key modifiers and virtual key of `chord`; `None` for a key
    /// without one on this layout.
    pub(super) fn hot_key(chord: &Chord) -> Option<(HOT_KEY_MODIFIERS, u32)> {
        let Chord { modifiers: m, key } = *chord;
        let vk = u32::try_from(crate::features::screen::keycode(key)?).ok()?;
        let modifiers = [
            (m.alt, MOD_ALT),
            (m.ctrl, MOD_CONTROL),
            (m.shift, MOD_SHIFT),
            (m.cmd, MOD_WIN),
        ]
        .into_iter()
        .filter(|(on, _)| *on)
        .fold(HOT_KEY_MODIFIERS(0), |all, (_, bit)| all | bit);
        Some((modifiers, vk))
    }

    /// Register each chord for the calling thread as hot key index + 1; the
    /// indices registered (one another app holds fails).
    fn register(chords: &[Chord]) -> Vec<usize> {
        chords
            .iter()
            .enumerate()
            .filter_map(|(index, chord)| {
                let (modifiers, vk) = hot_key(chord)?;
                // SAFETY: plain values; with no window the calling thread gets it.
                unsafe { RegisterHotKey(None, index as i32 + 1, modifiers | MOD_NOREPEAT, vk) }
                    .ok()?;
                Some(index)
            })
            .collect()
    }

    fn unregister(armed: &[usize]) {
        for &index in armed {
            // SAFETY: registered by this thread under this id.
            let _ = unsafe { UnregisterHotKey(None, index as i32 + 1) };
        }
    }

    pub fn reliable() -> bool {
        true
    }

    /// The watching thread's id (where `WM_QUIT` ends it) and the thread.
    struct Watcher {
        id: u32,
        thread: JoinHandle<()>,
    }

    static WATCH: Mutex<Option<Watcher>> = Mutex::new(None);

    pub fn watch(chords: &[Chord], pressed: async_channel::Sender<()>) -> Option<Vec<usize>> {
        unwatch();
        let mut slot = WATCH.lock().ok()?;
        let chords = chords.to_vec();
        let (registered, on_registered) = std::sync::mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("desktop-panic".into())
            .spawn(move || {
                let mut message = MSG::default();
                // SAFETY: an out pointer to a local. Peeking makes this
                // thread's message queue before its id is handed out.
                let _ = unsafe { PeekMessageW(&mut message, None, 0, 0, PM_NOREMOVE) };
                let armed = register(&chords);
                // SAFETY: no arguments.
                let id = unsafe { GetCurrentThreadId() };
                let _ = registered.send((id, armed.clone()));
                if armed.is_empty() {
                    return;
                }
                // 0 on WM_QUIT and -1 on an error both end the watch.
                // SAFETY: an out pointer to a local.
                while unsafe { GetMessageW(&mut message, None, 0, 0) }.0 > 0 {
                    if message.message == WM_HOTKEY {
                        let _ = pressed.try_send(());
                    }
                }
                unregister(&armed);
            })
            .ok()?;
        let (id, armed) = on_registered.recv().ok()?;
        if armed.is_empty() {
            let _ = thread.join();
            return None;
        }
        *slot = Some(Watcher { id, thread });
        Some(armed)
    }

    /// End the watching thread once it gave its hot keys back, so a new
    /// watcher can register them.
    pub fn unwatch() {
        let Some(watcher) = WATCH.lock().ok().and_then(|mut slot| slot.take()) else {
            return;
        };
        // SAFETY: plain values to a thread of this process.
        if unsafe { PostThreadMessageW(watcher.id, WM_QUIT, WPARAM(0), LPARAM(0)) }.is_ok() {
            let _ = watcher.thread.join();
        }
    }

    #[cfg(test)]
    mod tests {
        use gentle_core::screen_desktop::chord::{DEFAULT_STOP, parse_chord};
        use windows::Win32::UI::Input::KeyboardAndMouse::{MOD_ALT, MOD_CONTROL};

        /// Ctrl+Alt+Esc: VK_ESCAPE (0x1B) with Control and Alt.
        #[test]
        fn the_default_stop_is_control_alt_escape() {
            let chord = parse_chord(DEFAULT_STOP).unwrap();
            assert_eq!(super::hot_key(&chord), Some((MOD_CONTROL | MOD_ALT, 0x1B)));
        }
    }
}

#[cfg(target_os = "macos")]
mod keys {
    //! A Carbon hot key: delivered to the app whichever app has the keyboard,
    //! with no Accessibility or Input Monitoring permission (reading key state
    //! from other apps needs Input Monitoring).

    use std::ffi::c_void;
    use std::sync::{Mutex, OnceLock};

    use gentle_core::screen::Chord;

    type OsStatus = i32;
    type Ref = *mut c_void;
    type Handler = extern "C" fn(Ref, Ref, *mut c_void) -> OsStatus;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct EventHotKeyId {
        signature: u32,
        id: u32,
    }

    #[repr(C)]
    struct EventTypeSpec {
        class: u32,
        kind: u32,
    }

    #[link(name = "Carbon", kind = "framework")]
    unsafe extern "C" {
        fn GetApplicationEventTarget() -> Ref;
        fn InstallEventHandler(
            target: Ref,
            handler: Handler,
            count: u32,
            types: *const EventTypeSpec,
            data: *mut c_void,
            out: *mut Ref,
        ) -> OsStatus;
        fn RegisterEventHotKey(
            code: u32,
            modifiers: u32,
            id: EventHotKeyId,
            target: Ref,
            options: u32,
            out: *mut Ref,
        ) -> OsStatus;
        fn UnregisterEventHotKey(hot_key: Ref) -> OsStatus;
        fn GetEventParameter(
            event: Ref,
            name: u32,
            kind: u32,
            actual_kind: *mut u32,
            size: usize,
            actual_size: *mut usize,
            data: *mut c_void,
        ) -> OsStatus;
    }

    const fn code(name: &[u8; 4]) -> u32 {
        u32::from_be_bytes(*name)
    }

    /// This app's hot keys, told apart from any other in the process.
    const SIGNATURE: u32 = code(b"GSdc");
    const CLASS_KEYBOARD: u32 = code(b"keyb");
    const HOT_KEY_PRESSED: u32 = 5;
    const DIRECT_OBJECT: u32 = code(b"----");
    const TYPE_HOT_KEY_ID: u32 = code(b"hkid");
    const NOT_HANDLED: OsStatus = -9874;

    /// The Carbon key code and modifiers of `chord`: Command, Shift, Option
    /// and Control are bits 8, 9, 11 and 12. `None` for a key without a code.
    pub(super) fn carbon(chord: &Chord) -> Option<(u32, u32)> {
        let code = crate::features::screen::keycode(chord.key)?;
        let m = chord.modifiers;
        let modifiers = [
            (m.cmd, 1 << 8),
            (m.shift, 1 << 9),
            (m.alt, 1 << 11),
            (m.ctrl, 1 << 12),
        ]
        .into_iter()
        .filter(|(on, _)| *on)
        .fold(0, |all, (_, bit)| all | bit);
        Some((u32::from(code), modifiers))
    }

    /// The registered hot keys (as addresses) and where a press goes.
    struct Watch {
        hot_keys: Vec<usize>,
        pressed: Option<async_channel::Sender<()>>,
    }

    static WATCH: Mutex<Watch> = Mutex::new(Watch {
        hot_keys: Vec::new(),
        pressed: None,
    });

    extern "C" fn on_hot_key(_: Ref, event: Ref, _: *mut c_void) -> OsStatus {
        let mut id = EventHotKeyId {
            signature: 0,
            id: 0,
        };
        // SAFETY: Carbon hands a live hot-key event; `id` is the size given.
        let status = unsafe {
            GetEventParameter(
                event,
                DIRECT_OBJECT,
                TYPE_HOT_KEY_ID,
                std::ptr::null_mut(),
                size_of::<EventHotKeyId>(),
                std::ptr::null_mut(),
                (&raw mut id).cast(),
            )
        };
        if status != 0 || id.signature != SIGNATURE {
            return NOT_HANDLED;
        }
        if let Ok(watch) = WATCH.lock()
            && let Some(pressed) = &watch.pressed
        {
            let _ = pressed.try_send(());
        }
        0
    }

    /// Install the hot-key handler once; false when Carbon refused it.
    fn handler_installed() -> bool {
        static INSTALLED: OnceLock<bool> = OnceLock::new();
        *INSTALLED.get_or_init(|| {
            let types = EventTypeSpec {
                class: CLASS_KEYBOARD,
                kind: HOT_KEY_PRESSED,
            };
            // SAFETY: the handler is a plain function that lives forever.
            let status = unsafe {
                InstallEventHandler(
                    GetApplicationEventTarget(),
                    on_hot_key,
                    1,
                    &types,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
            status == 0
        })
    }

    /// Register each chord; the indices registered and their hot keys (one
    /// another app holds fails).
    fn register(chords: &[Chord]) -> (Vec<usize>, Vec<usize>) {
        let mut armed = Vec::new();
        let mut hot_keys = Vec::new();
        for (index, chord) in chords.iter().enumerate() {
            let registered = carbon(chord).and_then(|(code, modifiers)| {
                let mut hot_key: Ref = std::ptr::null_mut();
                let id = EventHotKeyId {
                    signature: SIGNATURE,
                    id: index as u32 + 1,
                };
                // SAFETY: plain values and an out pointer to a local.
                let status = unsafe {
                    RegisterEventHotKey(
                        code,
                        modifiers,
                        id,
                        GetApplicationEventTarget(),
                        0,
                        &mut hot_key,
                    )
                };
                (status == 0 && !hot_key.is_null()).then_some(hot_key as usize)
            });
            if let Some(hot_key) = registered {
                armed.push(index);
                hot_keys.push(hot_key);
            }
        }
        (armed, hot_keys)
    }

    fn unregister(hot_keys: &[usize]) {
        for &hot_key in hot_keys {
            // SAFETY: each came from `RegisterEventHotKey` and is freed once.
            unsafe { UnregisterEventHotKey(hot_key as Ref) };
        }
    }

    pub fn reliable() -> bool {
        true
    }

    pub fn watch(chords: &[Chord], pressed: async_channel::Sender<()>) -> Option<Vec<usize>> {
        if !handler_installed() {
            return None;
        }
        let (armed, hot_keys) = register(chords);
        if armed.is_empty() {
            return None;
        }
        let Ok(mut watch) = WATCH.lock() else {
            unregister(&hot_keys);
            return None;
        };
        unregister(&std::mem::replace(&mut watch.hot_keys, hot_keys));
        watch.pressed = Some(pressed);
        Some(armed)
    }

    pub fn unwatch() {
        if let Ok(mut watch) = WATCH.lock() {
            unregister(&std::mem::take(&mut watch.hot_keys));
            watch.pressed = None;
        }
    }

    #[cfg(test)]
    mod tests {
        use gentle_core::screen_desktop::chord::{DEFAULT_STOP, parse_chord};

        /// ⌃⌥⎋: Escape is key code 0x35; Control and Option are bits 12 and 11.
        #[test]
        fn the_default_stop_is_control_option_escape_for_carbon() {
            let chord = parse_chord(DEFAULT_STOP).unwrap();
            assert_eq!(super::carbon(&chord), Some((0x35, (1 << 12) | (1 << 11))));
            let command_shift_k = parse_chord("cmd-shift-k").unwrap();
            assert_eq!(
                super::carbon(&command_shift_k),
                Some((0x28, (1 << 8) | (1 << 9)))
            );
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod keys {
    use gentle_core::screen::Chord;

    pub fn reliable() -> bool {
        false
    }

    pub fn watch(_: &[Chord], _: async_channel::Sender<()>) -> Option<Vec<usize>> {
        None
    }

    pub fn unwatch() {}
}
