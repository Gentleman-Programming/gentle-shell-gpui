//! The indicator on Windows. GPUI's pop-up is already topmost and a tool
//! window, and shows without activating when opened with `focus: false`.
//! Making it layered and transparent makes the window system pass the mouse
//! to what is below, and `WS_EX_NOACTIVATE` keeps it from ever taking focus.

use std::ffi::c_void;

use gpui_kit::Window;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::Foundation::{COLORREF, HWND};
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GetWindowLongW, HWND_TOPMOST, IsWindowVisible, LWA_ALPHA, SWP_FRAMECHANGED,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetLayeredWindowAttributes, SetWindowLongW,
    SetWindowPos, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT,
};

/// What the OS guarantees makes a window passive: the mouse goes through it
/// (layered and transparent) and it is never activated.
const PASSIVE: u32 = WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0 | WS_EX_NOACTIVATE.0;

/// Make `window`, just opened as a pop-up, click-through, nonactivating and
/// topmost. On `Err` the caller closes it.
pub(crate) fn prepare(window: &Window) -> Result<(), String> {
    // GPUI's own `Window::window_handle` shadows the trait's.
    let hwnd = match HasWindowHandle::window_handle(window).map(|handle| handle.as_raw()) {
        Ok(RawWindowHandle::Win32(handle)) => HWND(handle.hwnd.get() as *mut c_void),
        _ => return Err("the desktop indicator couldn't find the app's window".into()),
    };
    // SAFETY: `hwnd` is the live window GPUI just opened, used on its thread.
    unsafe {
        let style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        let wanted = style | PASSIVE | WS_EX_TOOLWINDOW.0 | WS_EX_TOPMOST.0;
        SetWindowLongW(hwnd, GWL_EXSTYLE, wanted as i32);
        // A layered window draws nothing until it is given its opacity; full,
        // so GPUI's own per-pixel alpha is the only transparency.
        SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA)
            .map_err(|error| format!("the desktop indicator couldn't be layered: {error}"))?;
        SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        )
        .map_err(|error| format!("the desktop indicator couldn't be raised: {error}"))?;
    }
    if is_overlay(hwnd) {
        Ok(())
    } else {
        Err("Windows didn't make the desktop indicator click-through".into())
    }
}

/// A shown window the mouse passes through and that is never activated:
/// whoever made it, it takes no input, so what is under it is the target.
fn is_overlay(hwnd: HWND) -> bool {
    let style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
    style & PASSIVE == PASSIVE && unsafe { IsWindowVisible(hwnd) }.as_bool()
}
