//! The indicator on X11 and XWayland. GPUI makes a pop-up an
//! override-redirect window: the window manager never manages, stacks or
//! focuses it. So it is passive by an empty input shape (the pointer goes to
//! whatever is below), and kept above by watching the root window's stacking.

use std::time::Duration;

use gpui_kit::{Bounds, Pixels, PlatformDisplay, Window, point, px, size};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use x11rb::connection::Connection as _;
use x11rb::protocol::Event;
use x11rb::protocol::randr::{ConnectionExt as _, MonitorInfo, NotifyMask};
use x11rb::protocol::shape::{ConnectionExt as _, SK, SO};
use x11rb::protocol::xproto::{
    self, ChangeWindowAttributesAux, ConfigureWindowAux, ConnectionExt as _, EventMask, MapState,
    StackMode, WindowClass,
};
use x11rb::rust_connection::RustConnection;

/// How long after restacking the watcher lets other windows settle, so two
/// programs that both insist on being on top can't spin each other.
const SETTLE: Duration = Duration::from_millis(100);

/// GPUI exposes an X screen (root), which may span several monitors.
pub(crate) fn monitors(display: &dyn PlatformDisplay, scale: f32) -> Vec<Bounds<Pixels>> {
    let list = (|| {
        let (conn, _) = x11rb::connect(None).ok()?;
        let root = conn
            .setup()
            .roots
            .get(u64::from(display.id()) as usize)?
            .root;
        Some(
            conn.randr_get_monitors(root, true)
                .ok()?
                .reply()
                .ok()?
                .monitors,
        )
    })();
    monitor_bounds(display.bounds(), list.as_deref().unwrap_or_default(), scale)
}

fn monitor_bounds(
    root: Bounds<Pixels>,
    monitors: &[MonitorInfo],
    scale: f32,
) -> Vec<Bounds<Pixels>> {
    let logical = |n: f32| px(n / scale);
    let mut bounds = Vec::new();
    for m in monitors {
        let area = Bounds::new(
            point(logical(f32::from(m.x)), logical(f32::from(m.y))),
            size(logical(f32::from(m.width)), logical(f32::from(m.height))),
        );
        if m.width > 0 && m.height > 0 && !bounds.contains(&area) {
            bounds.push(area);
        }
    }
    if bounds.is_empty() {
        // Older X servers may not implement RandR 1.5.
        bounds.push(root);
    }
    bounds
}

fn x(error: impl std::fmt::Display) -> String {
    format!("X11: {error}")
}

/// Make `window`, just opened as a pop-up, click-through and above the other
/// windows, for as long as it lives. The input shape is emptied first, so
/// even a later `Err` leaves nothing that takes the pointer.
pub(crate) fn prepare(
    window: &Window,
    area: Bounds<Pixels>,
) -> Result<async_channel::Receiver<()>, String> {
    // GPUI's own `Window::window_handle` shadows the trait's.
    let id = match HasWindowHandle::window_handle(window).map(|handle| handle.as_raw()) {
        Ok(RawWindowHandle::Xcb(handle)) => handle.window.get(),
        Ok(RawWindowHandle::Xlib(handle)) => handle.window as u32,
        _ => {
            return Err(
                "the desktop indicator needs X11 or XWayland, and this window is on Wayland".into(),
            );
        }
    };
    let (conn, _) = x11rb::connect(None).map_err(x)?;
    // The window must be on the display this connection reaches.
    let geometry = conn
        .get_geometry(id)
        .map_err(x)?
        .reply()
        .map_err(|_| "the window isn't on the X display `DISPLAY` names".to_string())?;
    let root = geometry.root;
    let screen = conn
        .setup()
        .roots
        .iter()
        .position(|s| s.root == root)
        .ok_or("unknown X screen for desktop indicator")?;
    conn.shape_query_version()
        .map_err(x)?
        .reply()
        .map_err(|_| {
            "the X server has no Shape extension, so the window can't be click-through".to_string()
        })?;
    // An empty input region: no pointer event reaches this window.
    conn.shape_rectangles(
        SO::SET,
        SK::INPUT,
        xproto::ClipOrdering::UNSORTED,
        id,
        0,
        0,
        &[],
    )
    .map_err(x)?
    .check()
    .map_err(x)?;
    if !is_overlay(&conn, id) {
        return Err("the X server didn't make the window click-through".into());
    }
    if geometry.depth != 32 || !composited(&conn, screen) {
        return Err(
            "the desktop indicator needs a compositor: without one its window isn't transparent"
                .into(),
        );
    }
    // GPUI offsets X11 popups by two pixels. Align all four edges in
    // device pixels, including after a monitor moves or changes resolution.
    let physical = |value: Pixels| (f32::from(value) * window.scale_factor()).round();
    conn.configure_window(
        id,
        &ConfigureWindowAux::new()
            .x(physical(area.origin.x) as i32)
            .y(physical(area.origin.y) as i32)
            .width(physical(area.size.width) as u32)
            .height(physical(area.size.height) as u32),
    )
    .map_err(x)?
    .check()
    .map_err(x)?;
    keep_on_top(root, id)
}

/// Whether a compositing manager draws this screen (ICCCM's selection), or
/// the server is XWayland, whose windows a Wayland compositor always blends.
fn composited(conn: &RustConnection, screen: usize) -> bool {
    let selection = format!("_NET_WM_CM_S{screen}");
    let owned = conn
        .intern_atom(false, selection.as_bytes())
        .ok()
        .and_then(|cookie| cookie.reply().ok())
        .and_then(|atom| conn.get_selection_owner(atom.atom).ok()?.reply().ok())
        .is_some_and(|owner| owner.owner != x11rb::NONE);
    owned
        || conn
            .query_extension(b"XWAYLAND")
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .is_some_and(|extension| extension.present)
}

/// A shown override-redirect window with an empty input region: no window
/// manager can focus it and no pointer event can reach it, whoever made it.
pub(crate) fn is_overlay(conn: &RustConnection, window: xproto::Window) -> bool {
    let shown = conn
        .get_window_attributes(window)
        .ok()
        .and_then(|cookie| cookie.reply().ok())
        .is_some_and(|attributes| {
            attributes.override_redirect && attributes.map_state == MapState::VIEWABLE
        });
    shown
        && conn
            .shape_get_rectangles(window, SK::INPUT)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .is_some_and(|shape| shape.rectangles.is_empty())
}

/// Raise `window` above every window that is not itself an overlay each time
/// the root's stacking changes, until it is destroyed. Override-redirect
/// windows are stacked by whoever last raised one, so a window manager
/// raising an app would otherwise cover it.
fn keep_on_top(
    root: xproto::Window,
    window: xproto::Window,
) -> Result<async_channel::Receiver<()>, String> {
    // A connection of its own: events are read on a thread.
    let (conn, _) = x11rb::connect(None).map_err(x)?;
    conn.change_window_attributes(
        root,
        &ChangeWindowAttributesAux::new().event_mask(EventMask::SUBSTRUCTURE_NOTIFY),
    )
    .map_err(x)?;
    conn.change_window_attributes(
        window,
        &ChangeWindowAttributesAux::new().event_mask(EventMask::STRUCTURE_NOTIFY),
    )
    .map_err(x)?
    .check()
    .map_err(x)?;
    // X11 doesn't forward monitor changes through GPUI's display observer.
    let (changed, changes) = async_channel::bounded(1);
    if let Ok(cookie) = conn.randr_select_input(
        root,
        NotifyMask::SCREEN_CHANGE
            | NotifyMask::CRTC_CHANGE
            | NotifyMask::OUTPUT_CHANGE
            | NotifyMask::RESOURCE_CHANGE,
    ) {
        let _ = cookie.check();
    }
    // Where it is now.
    restack(&conn, root, window).ok_or("the desktop indicator's window disappeared")?;
    std::thread::Builder::new()
        .name("desktop-indicator-stack".into())
        .spawn(move || {
            while let Ok(event) = conn.wait_for_event() {
                let mut pending = Some(event);
                // Changes come in bursts; one look covers them all.
                while let Some(event) = pending {
                    match event {
                        Event::DestroyNotify(e) if e.window == window => return,
                        Event::RandrNotify(_) | Event::RandrScreenChangeNotify(_) => {
                            let _ = changed.try_send(());
                            return;
                        }
                        _ => {}
                    }
                    pending = conn.poll_for_event().ok().flatten();
                }
                match restack(&conn, root, window) {
                    Some(true) => std::thread::sleep(SETTLE),
                    Some(false) => {}
                    None => return,
                }
            }
        })
        .map_err(x)?;
    Ok(changes)
}

/// Put `window` on top of the root's children if a window that isn't an
/// overlay is above it. `Some(raised)`, or `None` when it is gone.
fn restack(conn: &RustConnection, root: xproto::Window, window: xproto::Window) -> Option<bool> {
    // Bottom to top.
    let children = conn.query_tree(root).ok()?.reply().ok()?.children;
    let at = children.iter().position(|child| *child == window)?;
    let covered = children[at + 1..].iter().any(|above| {
        conn.get_window_attributes(*above)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .is_some_and(|attributes| {
                attributes.map_state == MapState::VIEWABLE
                    && attributes.class != WindowClass::INPUT_ONLY
            })
            && !is_overlay(conn, *above)
    });
    if covered {
        conn.configure_window(
            window,
            &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
        )
        .ok()?;
        conn.flush().ok()?;
    }
    Some(covered)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn side_by_side_monitors_have_separate_centers_and_inner_edges() {
        let monitor = |x| MonitorInfo {
            x,
            width: 1920,
            height: 1080,
            ..Default::default()
        };

        let root = Bounds::new(point(px(0.), px(0.)), size(px(2560.), px(720.)));
        let bounds = monitor_bounds(root, &[monitor(0), monitor(1920)], 1.5);
        assert_eq!(bounds.len(), 2);
        assert_eq!(bounds[0].center().x, gpui_kit::px(640.));
        assert_eq!(bounds[1].center().x, gpui_kit::px(1920.));
        assert_eq!(bounds[0].right(), bounds[1].left());
        assert_eq!(bounds[1].bottom(), gpui_kit::px(720.));
    }

    #[test]
    #[ignore = "requires isolated dual-monitor composited X11 with an active desktop grant"]
    fn each_monitor_has_a_passive_frame_at_its_exact_bounds() {
        let (conn, screen) = x11rb::connect(None).unwrap();
        let root = conn.setup().roots[screen].root;
        let monitors = conn
            .randr_get_monitors(root, true)
            .unwrap()
            .reply()
            .unwrap()
            .monitors;
        assert_eq!(monitors.len(), 2);
        let mut expected: Vec<_> = monitors
            .iter()
            .map(|m| (m.x, m.y, m.width, m.height))
            .collect();
        let mut actual: Vec<_> = conn
            .query_tree(root)
            .unwrap()
            .reply()
            .unwrap()
            .children
            .into_iter()
            .filter(|&id| is_overlay(&conn, id))
            .map(|id| {
                let g = conn.get_geometry(id).unwrap().reply().unwrap();
                (g.x, g.y, g.width, g.height)
            })
            .collect();
        expected.sort_unstable();
        actual.sort_unstable();
        assert_eq!(actual, expected);
    }
}
