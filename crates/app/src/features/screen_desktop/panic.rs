//! The stop shortcut: the keys bound to "Stop desktop control" in
//! Configuration › Keyboard (Ctrl+Alt+Esc, ⌃⌥⎋ on macOS, until the user
//! changes them) end desktop control from anywhere, whichever app has the
//! keyboard. While a grant is on, macOS registers them as a hot key (Carbon
//! `RegisterEventHotKey`, which needs no permission); Windows and X11 read
//! those keys' state every 50 ms from a thread. The keys come from the app's
//! keymap, the one place that stores, validates and reports conflicts for
//! them; a binding that can't be watched (a sequence, a plain key) is shown
//! as unsupported. The app only promises the shortcut where it is watched:
//! not under Wayland, where the poll can't see keys a Wayland app gets, and
//! not when watching failed.

use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(any(target_os = "linux", windows))]
use std::time::Duration;

use crate::shared::keymap::display_keys as display;
use gentle_core::keymap;
use gentle_core::screen::Chord;
use gentle_core::screen_desktop::End;
use gentle_core::screen_desktop::chord::{self, DEFAULT_STOP, STOP_ACTION};
use gpui_kit::{App, Global};

use crate::shared::language;

#[cfg(any(target_os = "linux", windows))]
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
        shown: None,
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
            keys.shown.get_or_insert_with(|| display(&key.keys));
        }
    }
    cx.set_global(keys);
    if super::active(cx) {
        disarm(cx);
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

/// Whether a binding the watcher can read exists.
pub(super) fn is_set(cx: &App) -> bool {
    cx.try_global::<StopKeys>()
        .is_none_or(|keys| keys.shown.is_some())
}

/// Whether the shortcut will stop control from other apps once a grant is
/// on: a readable binding exists and this system can watch it. The grant
/// prompt only promises the shortcut then.
pub(super) fn will_work(cx: &App) -> bool {
    is_set(cx) && keys::reliable() && keys::can_watch(&chords(cx))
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
        // Nothing the poll can read is bound: Stop in the title bar and
        // the timeout still end control, and the grant prompt said so.
        return;
    }
    let id = WATCHERS.fetch_add(1, Ordering::SeqCst) + 1;
    ARMED.store(id, Ordering::SeqCst);
    let (pressed, on_pressed) = async_channel::bounded::<()>(1);
    if !keys::watch(id, &chords, pressed) {
        // Nothing can watch the keys (no X11 display, a hot key another app
        // holds): Stop in the title bar and the timeout still end control,
        // the strip says the shortcut doesn't work, and a later grant tries
        // again.
        let _ = ARMED.compare_exchange(id, 0, Ordering::SeqCst, Ordering::SeqCst);
        set_promised(false, cx);
        return;
    }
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
    set_promised(false, cx);
    keys::unwatch();
}

/// Read the keys with `pressed_now` every [`EVERY`] on a thread until they
/// are down (then say so on `pressed`) or watcher `id` is disarmed.
#[cfg(any(target_os = "linux", windows))]
fn poll(
    id: u64,
    pressed_now: impl Fn() -> bool + Send + 'static,
    pressed: async_channel::Sender<()>,
) -> bool {
    std::thread::Builder::new()
        .name("desktop-panic".into())
        .spawn(move || {
            while ARMED.load(Ordering::SeqCst) == id {
                if pressed_now() {
                    let _ = pressed.send_blocking(());
                    return;
                }
                std::thread::sleep(EVERY);
            }
        })
        .is_ok()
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
        fn open(chords: &[Chord]) -> Option<Self> {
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

        fn pressed(&self) -> bool {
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

    /// Under Wayland the poll only sees keys while an X11 window has the
    /// keyboard, never while a Wayland app does: it is a help there, not a
    /// promise.
    pub fn reliable() -> bool {
        std::env::var_os("WAYLAND_DISPLAY").is_none_or(|display| display.is_empty())
    }

    pub fn can_watch(chords: &[Chord]) -> bool {
        Keys::open(chords).is_some()
    }

    pub fn watch(id: u64, chords: &[Chord], pressed: async_channel::Sender<()>) -> bool {
        Keys::open(chords).is_some_and(|keys| super::poll(id, move || keys.pressed(), pressed))
    }

    /// The poll ends by itself once disarmed.
    pub fn unwatch() {}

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
    struct Keys(Vec<Vec<Vec<i32>>>);

    pub fn reliable() -> bool {
        true
    }

    pub fn can_watch(chords: &[Chord]) -> bool {
        Keys::open(chords).is_some()
    }

    pub fn watch(id: u64, chords: &[Chord], pressed: async_channel::Sender<()>) -> bool {
        Keys::open(chords).is_some_and(|keys| super::poll(id, move || keys.pressed(), pressed))
    }

    /// The poll ends by itself once disarmed.
    pub fn unwatch() {}

    impl Keys {
        fn open(chords: &[Chord]) -> Option<Self> {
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

        fn pressed(&self) -> bool {
            let down = |vk: &i32| unsafe { GetAsyncKeyState(*vk) } < 0;
            self.0
                .iter()
                .any(|chord| chord.iter().all(|group| group.iter().any(down)))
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

    /// Register every chord, or none: a hot key another app holds fails.
    fn register(chords: &[Chord]) -> Option<Vec<usize>> {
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
            match registered {
                Some(hot_key) => hot_keys.push(hot_key),
                None => {
                    unregister(&hot_keys);
                    return None;
                }
            }
        }
        (!hot_keys.is_empty()).then_some(hot_keys)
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

    /// Whether the chords can be registered now (tried and given back).
    pub fn can_watch(chords: &[Chord]) -> bool {
        register(chords)
            .map(|hot_keys| unregister(&hot_keys))
            .is_some()
    }

    pub fn watch(_: u64, chords: &[Chord], pressed: async_channel::Sender<()>) -> bool {
        if !handler_installed() {
            return false;
        }
        let Some(hot_keys) = register(chords) else {
            return false;
        };
        let Ok(mut watch) = WATCH.lock() else {
            unregister(&hot_keys);
            return false;
        };
        unregister(&std::mem::replace(&mut watch.hot_keys, hot_keys));
        watch.pressed = Some(pressed);
        true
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

    pub fn can_watch(_: &[Chord]) -> bool {
        false
    }

    pub fn watch(_: u64, _: &[Chord], _: async_channel::Sender<()>) -> bool {
        false
    }

    pub fn unwatch() {}
}
