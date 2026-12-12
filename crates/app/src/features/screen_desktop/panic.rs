//! The panic shortcut: Ctrl+Alt+Esc (⌃⌥⎋ on macOS) ends desktop control
//! from anywhere, whichever app has the keyboard. While a grant is on, a
//! thread reads those keys' state every 50 ms (no hotkey is registered, so
//! no other app loses the shortcut and nothing has to be undone).

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use gentle_core::screen_desktop::End;
use gpui_kit::App;

/// How the shortcut reads in the app's text.
#[cfg(target_os = "macos")]
pub(super) const KEYS: &str = "⌃⌥⎋";
#[cfg(not(target_os = "macos"))]
pub(super) const KEYS: &str = "Ctrl+Alt+Esc";

const EVERY: Duration = Duration::from_millis(50);

/// The armed watcher's number; 0 when none is.
static ARMED: AtomicU64 = AtomicU64::new(0);
static WATCHERS: AtomicU64 = AtomicU64::new(0);

/// Start watching for the shortcut, once per grant.
pub(super) fn arm(cx: &mut App) {
    if ARMED.load(Ordering::SeqCst) != 0 {
        return;
    }
    let id = WATCHERS.fetch_add(1, Ordering::SeqCst) + 1;
    ARMED.store(id, Ordering::SeqCst);
    let (pressed, on_pressed) = async_channel::bounded::<()>(1);
    let _ = std::thread::Builder::new()
        .name("desktop-panic".into())
        .spawn(move || {
            let Some(keys) = keys::Keys::open() else {
                // No keyboard to read (no X11 display): Stop in the title bar
                // and the timeout still end control; a later grant tries again.
                let _ = ARMED.compare_exchange(id, 0, Ordering::SeqCst, Ordering::SeqCst);
                eprintln!("desktop control: the panic shortcut can't read the keyboard");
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
                if super::active(cx) {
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

#[cfg(target_os = "linux")]
mod keys {
    use x11rb::connection::Connection as _;
    use x11rb::protocol::xproto::ConnectionExt as _;
    use x11rb::rust_connection::RustConnection;

    pub struct Keys {
        conn: RustConnection,
        ctrl: Vec<u8>,
        alt: Vec<u8>,
        esc: Vec<u8>,
    }

    impl Keys {
        /// The keycodes of Control, Alt (or AltGr) and Escape on this
        /// keyboard. `None` without an X11 display.
        pub fn open() -> Option<Self> {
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
            let (ctrl, alt, esc) = (
                codes(&[0xffe3, 0xffe4]),
                codes(&[0xffe9, 0xffea, 0xfe03]),
                codes(&[0xff1b]),
            );
            Some(Self {
                conn,
                ctrl,
                alt,
                esc,
            })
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
            down(&self.ctrl) && down(&self.alt) && down(&self.esc)
        }
    }

    #[cfg(test)]
    mod tests {
        use super::Keys;

        // Reads the keyboard only; without an X11 display there is nothing to read.
        #[test]
        fn the_shortcut_keys_are_found_and_read_as_up() {
            let Some(keys) = Keys::open() else {
                return;
            };
            assert!(!keys.ctrl.is_empty() && !keys.alt.is_empty() && !keys.esc.is_empty());
            assert!(!keys.pressed());
        }
    }
}

#[cfg(windows)]
mod keys {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, VIRTUAL_KEY, VK_CONTROL, VK_ESCAPE, VK_MENU,
    };

    pub struct Keys;

    impl Keys {
        pub fn open() -> Option<Self> {
            Some(Self)
        }

        pub fn pressed(&self) -> bool {
            let down = |vk: VIRTUAL_KEY| unsafe { GetAsyncKeyState(i32::from(vk.0)) } < 0;
            down(VK_CONTROL) && down(VK_MENU) && down(VK_ESCAPE)
        }
    }
}

#[cfg(target_os = "macos")]
mod keys {
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventSourceKeyState(state: i32, key: u16) -> bool;
    }

    /// `kCGEventSourceStateHIDSystemState`: the keys as the hardware has them.
    const HID: i32 = 1;

    pub struct Keys;

    impl Keys {
        pub fn open() -> Option<Self> {
            Some(Self)
        }

        pub fn pressed(&self) -> bool {
            let down = |keys: &[u16]| {
                keys.iter()
                    .any(|&k| unsafe { CGEventSourceKeyState(HID, k) })
            };
            // Control, Option, Escape (left and right).
            down(&[0x3B, 0x3E]) && down(&[0x3A, 0x3D]) && down(&[0x35])
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod keys {
    pub struct Keys;

    impl Keys {
        pub fn open() -> Option<Self> {
            None
        }

        pub fn pressed(&self) -> bool {
            false
        }
    }
}
