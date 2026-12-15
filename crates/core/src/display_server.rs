//! Which display server the app's window uses on Linux. Only X11 has child
//! windows, which the in-app browser (WebKitGTK) needs, so under a Wayland
//! session the window runs on XWayland whenever one is reachable, unless the
//! user asks for native Wayland with [`NATIVE_WAYLAND_ENV`]. Under WSLg the
//! default flips: its X11 window manager frames every XWayland window with a
//! light title bar no theme reaches (it lacks `_GTK_FRAME_EXTENTS`, so the
//! window can't draw its own), while its Wayland windows get none. On X11
//! with NVIDIA's driver the browser's WebKitGTK needs its frames in shared
//! memory ([`webkit_needs_shared_memory`]).

use std::ffi::OsStr;

/// Any value but empty or `0` keeps the window on Wayland under a Wayland
/// session, at the cost of the in-app browser; `0` keeps it on XWayland,
/// WSLg's frame included.
pub const NATIVE_WAYLAND_ENV: &str = "GENTLE_SHELL_GPUI_WAYLAND";

/// The display server a Linux window connects to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayServer {
    Wayland,
    X11,
    /// Neither variable names one: GPUI starts headless.
    None,
}

/// The window's display server from the session's `WAYLAND_DISPLAY` and
/// `DISPLAY`, the user's [`NATIVE_WAYLAND_ENV`] and `WSL_DISTRO_NAME`
/// (set inside WSL, whose WSLg names both servers). GPUI alone prefers
/// Wayland; the app prefers X11 (XWayland under a Wayland session) so the
/// in-app browser can embed, except under WSLg, and stays on Wayland when
/// asked to or when no X server is named. Empty variables name nothing, as
/// in GPUI.
pub fn linux_window(
    wayland_display: Option<&OsStr>,
    x11_display: Option<&OsStr>,
    native_wayland: Option<&OsStr>,
    wsl_distro: Option<&OsStr>,
) -> DisplayServer {
    let set = |value: Option<&OsStr>| value.is_some_and(|value| !value.is_empty());
    let native = match native_wayland.filter(|value| !value.is_empty()) {
        Some(value) => value != "0",
        None => set(wsl_distro),
    };
    match (set(wayland_display), set(x11_display)) {
        (true, true) if native => DisplayServer::Wayland,
        (_, true) => DisplayServer::X11,
        (true, false) => DisplayServer::Wayland,
        (false, false) => DisplayServer::None,
    }
}

/// WebKitGTK's switch that hands frames from its web process to the window in
/// shared memory instead of GBM buffers (DMA-BUF); WebKit still draws on the
/// GPU.
pub const WEBKIT_SHARED_MEMORY_ENV: &str = "WEBKIT_DMABUF_RENDERER_FORCE_SHM";

/// WebKitGTK's own variables that choose how it draws; a user who set any of
/// them already chose, so the app leaves the renderer alone.
const WEBKIT_RENDERER_ENVS: [&str; 3] = [
    WEBKIT_SHARED_MEMORY_ENV,
    "WEBKIT_DISABLE_DMABUF_RENDERER",
    "WEBKIT_DISABLE_COMPOSITING_MODE",
];

/// Whether the in-app browser's WebKitGTK must hand its frames over in shared
/// memory ([`WEBKIT_SHARED_MEMORY_ENV`]): the window is on X11 and NVIDIA's
/// driver is loaded, where WebKitGTK's DMA-BUF renderer fails to allocate GBM
/// buffers ("Failed to create GBM buffer … Invalid argument") and every page
/// stays black, unless the user set one of WebKit's renderer variables
/// (`user_set` says whether a variable is set). On Wayland the browser
/// doesn't embed, and on Mesa drivers DMA-BUF works, so nothing changes there.
pub fn webkit_needs_shared_memory(
    window: DisplayServer,
    nvidia_driver: bool,
    user_set: impl Fn(&str) -> bool,
) -> bool {
    window == DisplayServer::X11
        && nvidia_driver
        && !WEBKIT_RENDERER_ENVS.iter().any(|name| user_set(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(value: &str) -> Option<&OsStr> {
        Some(OsStr::new(value))
    }

    #[test]
    fn the_browser_hands_frames_over_in_shared_memory_only_on_x11_with_nvidia() {
        let unset = |_: &str| false;
        assert!(webkit_needs_shared_memory(DisplayServer::X11, true, unset));
        // Mesa drivers allocate GBM buffers fine.
        assert!(!webkit_needs_shared_memory(
            DisplayServer::X11,
            false,
            unset
        ));
        // The browser only embeds on X11.
        assert!(!webkit_needs_shared_memory(
            DisplayServer::Wayland,
            true,
            unset
        ));
        assert!(!webkit_needs_shared_memory(
            DisplayServer::None,
            true,
            unset
        ));
    }

    #[test]
    fn a_renderer_the_user_chose_for_webkit_wins() {
        for chosen in [
            "WEBKIT_DMABUF_RENDERER_FORCE_SHM",
            "WEBKIT_DISABLE_DMABUF_RENDERER",
            "WEBKIT_DISABLE_COMPOSITING_MODE",
        ] {
            assert!(
                !webkit_needs_shared_memory(DisplayServer::X11, true, |name| name == chosen),
                "{chosen}"
            );
        }
        // Other WebKit variables say nothing about the renderer.
        assert!(webkit_needs_shared_memory(
            DisplayServer::X11,
            true,
            |name| name == "WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS"
        ));
    }

    #[test]
    fn a_wayland_session_with_xwayland_runs_the_window_on_x11_unless_the_user_opts_out() {
        let (wayland, x11) = (os("wayland-0"), os(":0"));
        assert_eq!(linux_window(wayland, x11, None, None), DisplayServer::X11);
        assert_eq!(
            linux_window(wayland, x11, os("0"), None),
            DisplayServer::X11
        );
        assert_eq!(linux_window(wayland, x11, os(""), None), DisplayServer::X11);
        assert_eq!(
            linux_window(wayland, x11, os("1"), None),
            DisplayServer::Wayland
        );
    }

    #[test]
    fn under_wslg_the_window_stays_on_wayland_unless_the_user_asks_for_x11() {
        let (wayland, x11, wsl) = (os("wayland-0"), os(":0"), os("Ubuntu"));
        assert_eq!(
            linux_window(wayland, x11, None, wsl),
            DisplayServer::Wayland
        );
        assert_eq!(
            linux_window(wayland, x11, os(""), wsl),
            DisplayServer::Wayland
        );
        assert_eq!(linux_window(wayland, x11, os("0"), wsl), DisplayServer::X11);
        // An empty distro name is no WSL; X11 alone is still X11.
        assert_eq!(linux_window(wayland, x11, None, os("")), DisplayServer::X11);
        assert_eq!(linux_window(None, x11, None, wsl), DisplayServer::X11);
    }

    #[test]
    fn only_the_display_servers_the_session_names_are_used() {
        // Wayland without XWayland stays on Wayland; X11 alone is X11, even
        // when the user asked for Wayland.
        assert_eq!(
            linux_window(os("wayland-0"), None, None, None),
            DisplayServer::Wayland
        );
        assert_eq!(
            linux_window(os("wayland-0"), os(""), None, None),
            DisplayServer::Wayland
        );
        assert_eq!(
            linux_window(None, os(":0"), os("1"), None),
            DisplayServer::X11
        );
        assert_eq!(
            linux_window(os(""), os(":0"), os("1"), None),
            DisplayServer::X11
        );
        assert_eq!(linux_window(os(""), None, None, None), DisplayServer::None);
    }
}
