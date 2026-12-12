//! The display server the window uses on Linux: X11, through XWayland under
//! a Wayland session, so the in-app browser can embed WebKitGTK as a child
//! window (Wayland has none). `GENTLE_SHELL_GPUI_WAYLAND=1` keeps it on
//! Wayland, and so does WSLg unless that is `0`, since its XWayland windows
//! wear a frame the app can't remove
//! (`gentle_core::display_server::linux_window`). Only GPUI is told: the
//! process keeps `WAYLAND_DISPLAY`, so terminals and agents still run
//! Wayland programs natively.

use gentle_core::display_server::DisplayServer;

/// The display server the window connects to (Linux; elsewhere `None`).
pub fn window() -> DisplayServer {
    if !cfg!(target_os = "linux") {
        return DisplayServer::None;
    }
    gentle_core::display_server::linux_window(
        std::env::var_os("WAYLAND_DISPLAY").as_deref(),
        std::env::var_os("DISPLAY").as_deref(),
        std::env::var_os(gentle_core::display_server::NATIVE_WAYLAND_ENV).as_deref(),
        std::env::var_os("WSL_DISTRO_NAME").as_deref(),
    )
}

/// Have WebKitGTK hand the in-app browser's frames over in shared memory when
/// the window is on X11 and NVIDIA's kernel driver is loaded: there its
/// DMA-BUF renderer can't allocate GBM buffers and every page stays black
/// (`gentle_core::display_server::webkit_needs_shared_memory`). WebKit keeps
/// drawing on the GPU; only the hand-over to the window is a copy. A renderer
/// the user chose with WebKit's own variables wins. WebKit reads the
/// variable from the process environment, which the app's terminals and
/// agents inherit too, so it is set first thing in `main`, while no other
/// thread exists.
#[cfg(target_os = "linux")]
pub fn prepare_webkit() {
    use gentle_core::display_server::{WEBKIT_SHARED_MEMORY_ENV, webkit_needs_shared_memory};
    let nvidia = std::path::Path::new("/sys/module/nvidia").exists();
    if webkit_needs_shared_memory(window(), nvidia, |name| std::env::var_os(name).is_some()) {
        // SAFETY: called first thing in `main`, before any other thread
        // exists, so nothing reads the environment while it changes.
        unsafe { std::env::set_var(WEBKIT_SHARED_MEMORY_ENV, "1") };
    }
}

/// The windowing GPUI starts in when it isn't the one it would pick itself:
/// X11 under a Wayland session. Programs GPUI launches for the app (a URL's
/// browser, `xdg-open`) get this environment, so they too start on XWayland
/// unless they are already running.
#[cfg(target_os = "linux")]
pub fn windowing() -> Option<gpui_kit::WindowingRequest> {
    let detected = gpui_kit::GraphicalEnvironment::detect();
    let on_wayland = detected
        .wayland_display
        .as_ref()
        .is_some_and(|display| !display.is_empty());
    (on_wayland && window() == DisplayServer::X11).then_some(gpui_kit::WindowingRequest::Windowed(
        gpui_kit::GraphicalEnvironment {
            wayland_display: None,
            ..detected
        },
    ))
}
