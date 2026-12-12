//! The indicator on macOS. GPUI's pop-up is a nonactivating panel, shown
//! without focus when opened with `focus: false`. The window ignores the
//! mouse, floats at the overlay level (above menus, the Dock and full-screen
//! apps) on every Space, and stays out of the window cycle.

use std::ffi::c_void;
use std::os::unix::ffi::OsStringExt as _;
use std::path::PathBuf;

use gpui_kit::Window;
use objc2_app_kit::{NSView, NSWindowCollectionBehavior};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

/// `kCGOverlayWindowLevel`: above the pop-up menu level. It is also the
/// `kCGWindowLayer` the window server lists the window with.
const LEVEL: isize = 102;

unsafe extern "C" {
    // libproc, part of libSystem.
    fn proc_pidpath(pid: i32, buffer: *mut c_void, size: u32) -> i32;
}

/// Make `window`, just opened as a pop-up, ignore the mouse and float above
/// the other windows. On `Err` the caller closes it.
pub(crate) fn prepare(window: &Window) -> Result<(), String> {
    // GPUI's own `Window::window_handle` shadows the trait's.
    let RawWindowHandle::AppKit(handle) = HasWindowHandle::window_handle(window)
        .map_err(|error| format!("the desktop indicator couldn't find the app's window: {error}"))?
        .as_raw()
    else {
        return Err("the desktop indicator couldn't find the app's window".into());
    };
    // SAFETY: GPUI's content view lives as long as its window.
    let view: &NSView = unsafe { handle.ns_view.cast().as_ref() };
    let window = view
        .window()
        .ok_or("the desktop indicator's view isn't in a window")?;
    window.setIgnoresMouseEvents(true);
    window.setLevel(LEVEL);
    window.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::Stationary
            | NSWindowCollectionBehavior::FullScreenAuxiliary
            | NSWindowCollectionBehavior::IgnoresCycle,
    );
    window.setHasShadow(false);
    // In front without making the app active.
    window.orderFrontRegardless();
    if window.ignoresMouseEvents() && window.level() == LEVEL {
        Ok(())
    } else {
        Err("macOS didn't make the desktop indicator click-through".into())
    }
}

/// Whether the window server's entry, `layer` owned by process `pid`, is the
/// indicator. The window server doesn't say whether a window takes the mouse,
/// so this is the one level only this very executable puts a window at.
pub(crate) fn is_overlay(layer: i64, pid: u32) -> bool {
    layer == LEVEL as i64 && executable(pid).is_some_and(|path| Some(path) == own_executable())
}

fn own_executable() -> Option<PathBuf> {
    std::fs::canonicalize(std::env::current_exe().ok()?).ok()
}

fn executable(pid: u32) -> Option<PathBuf> {
    // PROC_PIDPATHINFO_MAXSIZE.
    let mut path = vec![0u8; 4096];
    // SAFETY: the buffer is as long as the size says.
    let length = unsafe { proc_pidpath(pid as i32, path.as_mut_ptr().cast(), path.len() as u32) };
    path.truncate(usize::try_from(length).ok().filter(|length| *length > 0)?);
    std::fs::canonicalize(PathBuf::from(std::ffi::OsString::from_vec(path))).ok()
}
