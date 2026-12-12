//! The native side of the desktop-control indicator: a full-display GPUI
//! window (a transparent `WindowKind::PopUp`, opened with `focus: false`)
//! that shows the user an agent is driving the desktop, and that the pointer
//! and keyboard must never notice.
//!
//! - [`prepare`] makes an opened window click-through, nonactivating and
//!   above ordinary windows, or says why this system can't. On `Err` the
//!   caller closes the window: nothing may stay on screen half-prepared.
//! - On X11 and macOS `is_overlay` is how `gentle-screen` (another process,
//!   reading the OS) tells such a window from an app's, so a click, a window
//!   list or a blocklist check never mistakes it for what is under it. It
//!   accepts only what the OS itself guarantees is passive, never a title.
//!
//! Supported: Windows, macOS and Linux on X11 or XWayland with a compositor.
//! Native Wayland windows and X11 without a compositor aren't (the window
//! would be opaque or can't be click-through): `prepare` fails there.

#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod native;
#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod native;
#[cfg(windows)]
#[path = "windows.rs"]
mod native;

#[cfg(target_os = "linux")]
pub(crate) use native::monitors;
pub(crate) use native::prepare;
// On Windows WindowFromPoint already skips layered click-through windows.
// Never guess a target from rectangles beneath a window in the z-order.
#[cfg(not(windows))]
pub(crate) use native::is_overlay;
