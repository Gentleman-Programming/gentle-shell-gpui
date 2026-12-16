//! `gentle-screen` on Linux: X11 (or XWayland) through x11rb. Windows are
//! the window manager's client list, captures are the root window's pixels
//! under a window (what a compositor shows), and input is XTEST.

use std::collections::HashSet;
use std::io::Cursor;
use std::time::Duration;

use crate::platform::desktop_indicator;
use atspi::object_ref::ObjectRefOwned;
use atspi::proxy::{
    accessible::AccessibleProxy, bus::BusProxy, component::ComponentProxy, text::TextProxy,
    value::ValueProxy,
};
use atspi::{CoordType, Interface, Role as AtspiRole, State, zbus};
use gentle_core::screen::{Button, Chord, Key, Window};
use gentle_core::screen_risk::{Element, Focus, Role};
use x11rb::connection::{Connection as _, RequestConnection as _};
use x11rb::protocol::xproto::{
    self, Atom, AtomEnum, ClientMessageEvent, ConfigureWindowAux, ConnectionExt as _, EventMask,
    ImageFormat, ImageOrder, MapState, StackMode, WindowClass,
};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;

/// An X connection and its first screen's root window.
struct Display {
    conn: RustConnection,
    root: xproto::Window,
    width: u16,
    height: u16,
}

fn x(e: impl std::fmt::Display) -> String {
    format!("X11: {e}")
}

fn connect() -> Result<Display, String> {
    if std::env::var_os("DISPLAY").is_none_or(|d| d.is_empty()) {
        return Err("gentle-screen needs an X11 session (or XWayland)".into());
    }
    let (conn, screen) = x11rb::connect(None).map_err(x)?;
    let s = &conn.setup().roots[screen];
    let (root, width, height) = (s.root, s.width_in_pixels, s.height_in_pixels);
    Ok(Display {
        conn,
        root,
        width,
        height,
    })
}

impl Display {
    fn atom(&self, name: &str) -> Result<Atom, String> {
        Ok(self
            .conn
            .intern_atom(false, name.as_bytes())
            .map_err(x)?
            .reply()
            .map_err(x)?
            .atom)
    }

    /// A property's raw value, or `None` when the window has none.
    fn property(
        &self,
        window: xproto::Window,
        name: impl Into<Atom>,
        kind: impl Into<Atom>,
    ) -> Option<xproto::GetPropertyReply> {
        let reply = self
            .conn
            .get_property(false, window, name, kind, 0, u32::MAX / 4)
            .ok()?
            .reply()
            .ok()?;
        (reply.format != 0).then_some(reply)
    }

    /// Wait until the server has handled every request sent.
    fn sync(&self) -> Result<(), String> {
        self.conn.get_input_focus().map_err(x)?.reply().map_err(x)?;
        Ok(())
    }

    fn fake(&self, kind: u8, detail: u8, x_: i16, y: i16) -> Result<(), String> {
        self.conn
            .xtest_fake_input(kind, detail, 0, self.root, x_, y, 0)
            .map_err(x)?;
        Ok(())
    }

    /// A key (keycode) down or up.
    fn press(&self, code: u8, down: bool) -> Result<(), String> {
        let kind = if down {
            xproto::KEY_PRESS_EVENT
        } else {
            xproto::KEY_RELEASE_EVENT
        };
        self.fake(kind, code, 0, 0)
    }

    /// Move the pointer to `x`, `y` of `w`.
    fn move_to(&self, w: &Window, x_: f64, y: f64) -> Result<(), String> {
        let (x_, y) = ((w.x + x_).round() as i16, (w.y + y).round() as i16);
        self.fake(xproto::MOTION_NOTIFY_EVENT, 0, x_, y)
    }

    fn button(&self, button: u8) -> Result<(), String> {
        self.fake(xproto::BUTTON_PRESS_EVENT, button, 0, 0)?;
        self.fake(xproto::BUTTON_RELEASE_EVENT, button, 0, 0)
    }

    /// A PNG of the root window's `x`, `y`, `width`×`height` (clamped to the screen).
    fn capture(&self, x_: f64, y: f64, width: f64, height: f64) -> Result<Vec<u8>, String> {
        let left = x_.max(0.).round() as i32;
        let top = y.max(0.).round() as i32;
        let right = ((x_ + width).round() as i32).min(i32::from(self.width));
        let bottom = ((y + height).round() as i32).min(i32::from(self.height));
        if right <= left || bottom <= top {
            return Err("the window is off screen".into());
        }
        let (w, h) = ((right - left) as u16, (bottom - top) as u16);
        let image = self
            .conn
            .get_image(
                ImageFormat::Z_PIXMAP,
                self.root,
                left as i16,
                top as i16,
                w,
                h,
                !0,
            )
            .map_err(x)?
            .reply()
            .map_err(x)?;
        let setup = self.conn.setup();
        let bits = setup
            .pixmap_formats
            .iter()
            .find(|f| f.depth == image.depth)
            .map(|f| f.bits_per_pixel);
        if !matches!(image.depth, 24 | 32)
            || bits != Some(32)
            || setup.image_byte_order != ImageOrder::LSB_FIRST
        {
            return Err(format!(
                "unsupported X11 screen format (depth {})",
                image.depth
            ));
        }
        let (w, h) = (u32::from(w), u32::from(h));
        // Rows are 32-bit pixels, BGRX in memory.
        let mut rgba = Vec::with_capacity(w as usize * h as usize * 4);
        for [b, g, r, _] in image
            .data
            .as_chunks::<4>()
            .0
            .iter()
            .take(w as usize * h as usize)
        {
            rgba.extend_from_slice(&[*r, *g, *b, 255]);
        }
        let buffer = image::RgbaImage::from_raw(w, h, rgba)
            .ok_or("the X11 image is shorter than its size")?;
        let mut png = Cursor::new(Vec::new());
        buffer
            .write_to(&mut png, image::ImageFormat::Png)
            .map_err(|e| e.to_string())?;
        Ok(png.into_inner())
    }
}

/// Visible app windows, frontmost first.
pub fn windows() -> Result<Vec<Window>, String> {
    let d = connect()?;
    let stacking = d.atom("_NET_CLIENT_LIST_STACKING")?;
    let list = d.atom("_NET_CLIENT_LIST")?;
    let mut ids: Vec<u32> = d
        .property(d.root, stacking, AtomEnum::WINDOW)
        .or_else(|| d.property(d.root, list, AtomEnum::WINDOW))
        .and_then(|p| p.value32().map(Iterator::collect))
        .ok_or("no window list: gentle-screen needs a window manager")?;
    // Stacking lists bottom to top.
    ids.reverse();
    let kind = d.atom("_NET_WM_WINDOW_TYPE")?;
    let normal = d.atom("_NET_WM_WINDOW_TYPE_NORMAL")?;
    let dialog = d.atom("_NET_WM_WINDOW_TYPE_DIALOG")?;
    let pid = d.atom("_NET_WM_PID")?;
    let name = d.atom("_NET_WM_NAME")?;
    let utf8 = d.atom("UTF8_STRING")?;
    let mut found = Vec::new();
    for id in ids {
        let Ok(attributes) = d.conn.get_window_attributes(id).map_err(x)?.reply() else {
            continue;
        };
        if attributes.map_state != MapState::VIEWABLE {
            continue;
        }
        let kinds: Option<Vec<u32>> = d
            .property(id, kind, AtomEnum::ATOM)
            .and_then(|p| p.value32().map(Iterator::collect));
        if kinds.is_some_and(|k| !k.contains(&normal) && !k.contains(&dialog)) {
            continue;
        }
        let (Ok(geometry), Ok(origin)) = (
            d.conn.get_geometry(id).map_err(x)?.reply(),
            d.conn
                .translate_coordinates(id, d.root, 0, 0)
                .map_err(x)?
                .reply(),
        ) else {
            continue;
        };
        let text = |p: xproto::GetPropertyReply| String::from_utf8_lossy(&p.value).into_owned();
        let title = d
            .property(id, name, utf8)
            .or_else(|| d.property(id, AtomEnum::WM_NAME, AtomEnum::ANY))
            .map(text)
            .unwrap_or_default();
        // WM_CLASS is "instance\0class\0".
        let app = d
            .property(id, AtomEnum::WM_CLASS, AtomEnum::STRING)
            .map(|p| {
                let parts: Vec<&[u8]> = p.value.split(|b| *b == 0).collect();
                String::from_utf8_lossy(parts.get(1).filter(|c| !c.is_empty()).unwrap_or(&parts[0]))
                    .into_owned()
            })
            .unwrap_or_default();
        found.push(Window {
            id: u64::from(id),
            pid: d
                .property(id, pid, AtomEnum::CARDINAL)
                .and_then(|p| p.value32()?.next())
                .unwrap_or(0),
            app,
            title,
            x: f64::from(origin.dst_x),
            y: f64::from(origin.dst_y),
            width: f64::from(geometry.width),
            height: f64::from(geometry.height),
        });
    }
    Ok(found)
}

/// The whole screen as a window: where `--screen` points live (root pixels).
pub fn screen_window() -> Result<Window, String> {
    let d = connect()?;
    Ok(Window {
        id: 0,
        pid: 0,
        app: String::new(),
        title: String::new(),
        x: 0.,
        y: 0.,
        width: f64::from(d.width),
        height: f64::from(d.height),
    })
}

/// The app at a point of the screen: going down from the root, the first
/// window there that names its process (an app, a panel, the desktop).
/// None does (a native Wayland window, the bare root): an error, so input
/// never goes where no app can be checked.
pub fn window_at(at_x: f64, at_y: f64) -> Result<Window, String> {
    let d = connect()?;
    let pid_atom = d.atom("_NET_WM_PID")?;
    // The pixel XTEST and the accessibility reader use too (they round).
    let (px, py) = (at_x.round() as i16, at_y.round() as i16);
    let mut current = d.root;
    // A window tree is shallow; the bound only guards a broken one.
    for _ in 0..16 {
        let child = if current == d.root {
            top_level_at(&d, px, py)?
        } else {
            d.conn
                .translate_coordinates(d.root, current, px, py)
                .map_err(x)?
                .reply()
                .map_err(x)?
                .child
        };
        if child == x11rb::NONE {
            break;
        }
        current = child;
        let Some(pid) = d
            .property(child, pid_atom, AtomEnum::CARDINAL)
            .and_then(|p| p.value32()?.next())
        else {
            continue;
        };
        // WM_CLASS is "instance\0class\0".
        let app = d
            .property(child, AtomEnum::WM_CLASS, AtomEnum::STRING)
            .map(|p| {
                let parts: Vec<&[u8]> = p.value.split(|b| *b == 0).collect();
                String::from_utf8_lossy(parts.get(1).filter(|c| !c.is_empty()).unwrap_or(&parts[0]))
                    .into_owned()
            })
            .unwrap_or_default();
        let geometry = d.conn.get_geometry(child).map_err(x)?.reply().map_err(x)?;
        let origin = d
            .conn
            .translate_coordinates(child, d.root, 0, 0)
            .map_err(x)?
            .reply()
            .map_err(x)?;
        return Ok(Window {
            id: u64::from(child),
            pid,
            app,
            title: String::new(),
            x: f64::from(origin.dst_x),
            y: f64::from(origin.dst_y),
            width: f64::from(geometry.width),
            height: f64::from(geometry.height),
        });
    }
    Err("no app can be told at that point (a Wayland window, or no window): click inside a window instead".into())
}

/// The top-level window the X server finds at a point, unless it is the
/// desktop-control indicator, which the pointer passes through: then the
/// window below it that covers the point (`NONE` if there is none).
fn top_level_at(d: &Display, px: i16, py: i16) -> Result<xproto::Window, String> {
    let hit = d
        .conn
        .translate_coordinates(d.root, d.root, px, py)
        .map_err(x)?
        .reply()
        .map_err(x)?
        .child;
    if hit == x11rb::NONE || !desktop_indicator::is_overlay(&d.conn, hit) {
        return Ok(hit);
    }
    // X11 may report a window by its bounding shape even when its input
    // shape is empty. Require both shapes to match before attributing input.
    use x11rb::protocol::shape::{ConnectionExt as _, SK};
    let stack = d.conn.query_tree(d.root).map_err(x)?.reply().map_err(x)?;
    for &below in stack
        .children
        .iter()
        .rev()
        .skip_while(|w| **w != hit)
        .skip(1)
    {
        let attributes = d
            .conn
            .get_window_attributes(below)
            .map_err(x)?
            .reply()
            .map_err(x)?;
        if attributes.map_state != MapState::VIEWABLE {
            continue;
        }
        let g = d.conn.get_geometry(below).map_err(x)?.reply().map_err(x)?;
        let dx = i32::from(px) - i32::from(g.x) - i32::from(g.border_width);
        let dy = i32::from(py) - i32::from(g.y) - i32::from(g.border_width);
        let border = i32::from(g.border_width);
        if !(-border..i32::from(g.width) + border).contains(&dx)
            || !(-border..i32::from(g.height) + border).contains(&dy)
        {
            continue;
        }
        let covers = |kind| -> Result<bool, String> {
            let shape = d
                .conn
                .shape_get_rectangles(below, kind)
                .map_err(x)?
                .reply()
                .map_err(x)?;
            Ok(shape.rectangles.iter().any(|r| {
                (0..i32::from(r.width)).contains(&(dx - i32::from(r.x)))
                    && (0..i32::from(r.height)).contains(&(dy - i32::from(r.y)))
            }))
        };
        if covers(SK::BOUNDING)? && covers(SK::INPUT)? {
            return Ok(if attributes.class == WindowClass::INPUT_ONLY {
                x11rb::NONE
            } else {
                below
            });
        }
    }
    Ok(x11rb::NONE)
}

/// The accessibility element under `x`, `y` (X11 root pixels) and up to
/// seven ancestors, nearest first. `None` if unreadable.
pub fn element_at(w: &Window, x: f64, y: f64) -> Option<Vec<Element>> {
    let (x, y) = (x.round(), y.round());
    let range = f64::from(i16::MIN)..=f64::from(i16::MAX);
    if !range.contains(&x) || !range.contains(&y) {
        return None;
    }
    read_atspi(async {
        AtspiApp::for_pid(w.pid)
            .await?
            .element_at(x as i32, y as i32)
            .await
    })
}

/// The accessibility element focused in `w`'s process. `None` if unreadable.
pub fn focused_in(w: &Window) -> Option<Focus> {
    read_atspi(async { AtspiApp::for_pid(w.pid).await?.focused().await })
}

const AT_SPI_CALL_TIMEOUT: Duration = Duration::from_millis(250);
const AT_SPI_READ_TIMEOUT: Duration = Duration::from_secs(1);

fn read_atspi<T>(read: impl Future<Output = Option<T>>) -> Option<T> {
    // zbus's method timeout only covers replies, not the handshake or the
    // whole tree walk. Race the entire read without leaving a blocked thread.
    smol::block_on(smol::future::or(
        async {
            smol::Timer::after(AT_SPI_READ_TIMEOUT).await;
            None
        },
        read,
    ))
}

struct AtspiApp {
    bus: zbus::Connection,
    root: ObjectRefOwned,
}

impl AtspiApp {
    async fn for_pid(pid: u32) -> Option<Self> {
        if pid == 0 {
            return None;
        }
        let session = zbus::connection::Builder::session()
            .ok()?
            .method_timeout(AT_SPI_CALL_TIMEOUT)
            .build()
            .await
            .ok()?;
        let address = BusProxy::new(&session)
            .await
            .ok()?
            .get_address()
            .await
            .ok()?;
        let bus = zbus::connection::Builder::address(address.as_str())
            .ok()?
            .method_timeout(AT_SPI_CALL_TIMEOUT)
            .build()
            .await
            .ok()?;
        let registry = AccessibleProxy::builder(&bus)
            .destination("org.a11y.atspi.Registry")
            .ok()?
            .build()
            .await
            .ok()?;
        let dbus = zbus::fdo::DBusProxy::new(&bus).await.ok()?;
        let mut root = None;
        for app in registry.get_children().await.ok()? {
            let name = app.name()?.clone();
            if dbus
                .get_connection_unix_process_id(name.into())
                .await
                .ok()?
                != pid
            {
                continue;
            }
            // No reliable way to choose between multiple roots for this PID.
            if root.replace(app).is_some() {
                return None;
            }
        }
        Some(Self { bus, root: root? })
    }

    fn owns(&self, node: &ObjectRefOwned) -> bool {
        // Pin every object to the unique bus name whose PID was verified.
        node.name().is_some() && node.name() == self.root.name()
    }

    async fn proxy<P>(&self, node: &ObjectRefOwned) -> Option<P>
    where
        P: zbus::proxy::Defaults + From<zbus::Proxy<'static>>,
    {
        if !self.owns(node) {
            return None;
        }
        zbus::proxy::Builder::new(&self.bus)
            .destination(node.name()?.clone())
            .ok()?
            .path(node.path().clone())
            .ok()?
            .cache_properties(zbus::proxy::CacheProperties::No)
            .build()
            .await
            .ok()
    }

    async fn children(&self, node: &ObjectRefOwned) -> Option<Vec<ObjectRefOwned>> {
        let accessible: AccessibleProxy<'_> = self.proxy(node).await?;
        let children = accessible.get_children().await.ok()?;
        children
            .iter()
            .all(|child| self.owns(child))
            .then_some(children)
    }

    async fn element_at(&self, x: i32, y: i32) -> Option<Vec<Element>> {
        let mut window = None;
        for top in self.children(&self.root).await? {
            let component: ComponentProxy<'_> = self.proxy(&top).await?;
            if component.contains(x, y, CoordType::Screen).await.ok()?
                && window.replace(top).is_some()
            {
                // Two top-level windows of the same process cover the point.
                return None;
            }
        }
        let window = window?;
        let component: ComponentProxy<'_> = self.proxy(&window).await?;
        let mut node = component
            .get_accessible_at_point(x, y, CoordType::Screen)
            .await
            .ok()?;
        if !self.owns(&node) || node == window || node == self.root {
            return None;
        }
        let mut seen = HashSet::from([window, self.root.clone()]);
        loop {
            if !seen.insert(node.clone()) {
                return None;
            }
            let accessible: AccessibleProxy<'_> = self.proxy(&node).await?;
            if !accessible
                .get_interfaces()
                .await
                .ok()?
                .contains(Interface::Component)
            {
                break;
            }
            let component: ComponentProxy<'_> = self.proxy(&node).await?;
            let child = component
                .get_accessible_at_point(x, y, CoordType::Screen)
                .await
                .ok()?;
            if child.is_null() || child == node {
                break;
            }
            node = child;
        }

        let mut chain = Vec::new();
        seen.clear();
        for _ in 0..8 {
            if !seen.insert(node.clone()) {
                break;
            }
            let Some(element) = self.element(&node).await else {
                break;
            };
            chain.push(element);
            if node == self.root || chain.len() == 8 {
                break;
            }
            let Some(accessible): Option<AccessibleProxy<'_>> = self.proxy(&node).await else {
                break;
            };
            let Ok(parent) = accessible.parent().await else {
                break;
            };
            node = parent;
        }
        (!chain.is_empty()).then_some(chain)
    }

    async fn focused(&self) -> Option<Focus> {
        let mut pending = vec![self.root.clone()];
        let mut seen = HashSet::new();
        for _ in 0..2000 {
            let node = pending.pop()?;
            if !seen.insert(node.clone()) {
                return None;
            }
            let accessible: AccessibleProxy<'_> = self.proxy(&node).await?;
            let state = accessible.get_state().await.ok()?;
            if state.contains(State::Defunct) {
                return None;
            }
            if state.contains(State::Focused) {
                return Some(Focus {
                    element: self.element(&node).await?,
                    is_default_button: state.contains(State::IsDefault),
                    default_button: None,
                });
            }
            pending.extend(self.children(&node).await?.into_iter().rev());
        }
        None
    }

    async fn element(&self, node: &ObjectRefOwned) -> Option<Element> {
        let accessible: AccessibleProxy<'_> = self.proxy(node).await?;
        let native_role = accessible.get_role().await.ok()?;
        if native_role == AtspiRole::Invalid {
            return None;
        }
        let mut entry = None;
        if native_role == AtspiRole::ComboBox {
            for child in self.children(node).await? {
                let accessible: AccessibleProxy<'_> = self.proxy(&child).await?;
                if accessible.get_role().await.ok()? == AtspiRole::Entry {
                    entry = Some(child);
                    break;
                }
            }
        }
        let role = screen_role(native_role, entry.is_some());
        let name = accessible.name().await.ok()?;
        let description = accessible.description().await.ok()?;
        // Never put password contents in a label that may reach a dialog.
        let content = if role == Role::TextField && native_role != AtspiRole::PasswordText {
            self.text_value(entry.as_ref().unwrap_or(node)).await?
        } else {
            String::new()
        };
        let label = gentle_core::screen_risk::join_label([
            name.as_str(),
            description.as_str(),
            content.as_str(),
        ]);
        Some(Element { role, label })
    }

    async fn text_value(&self, node: &ObjectRefOwned) -> Option<String> {
        let accessible: AccessibleProxy<'_> = self.proxy(node).await?;
        let interfaces = accessible.get_interfaces().await.ok()?;
        if interfaces.contains(Interface::Text) {
            let text: TextProxy<'_> = self.proxy(node).await?;
            let length = text.character_count().await.ok()?;
            // Avoid pulling a whole document into a short action label.
            if (1..=256).contains(&length) {
                return text.get_text(0, length).await.ok();
            }
        }
        if interfaces.contains(Interface::Value) {
            let value: ValueProxy<'_> = self.proxy(node).await?;
            return Some(value.current_value().await.ok()?.to_string());
        }
        Some(String::new())
    }
}

fn screen_role(role: AtspiRole, has_entry: bool) -> Role {
    match role {
        AtspiRole::Button | AtspiRole::PushButtonMenu => Role::Button,
        AtspiRole::MenuItem | AtspiRole::CheckMenuItem | AtspiRole::RadioMenuItem => Role::MenuItem,
        AtspiRole::Link => Role::Link,
        AtspiRole::Entry | AtspiRole::Text | AtspiRole::PasswordText | AtspiRole::Editbar => {
            Role::TextField
        }
        AtspiRole::ComboBox if has_entry => Role::TextField,
        AtspiRole::Frame
        | AtspiRole::Window
        | AtspiRole::Panel
        | AtspiRole::Filler
        | AtspiRole::ScrollPane
        | AtspiRole::DocumentWeb
        | AtspiRole::DocumentFrame => Role::Container,
        _ => Role::Other,
    }
}

/// A PNG of what the screen shows where `w` is.
pub fn capture_window(w: &Window) -> Result<Vec<u8>, String> {
    connect()?.capture(w.x, w.y, w.width, w.height)
}

/// A PNG of the whole screen.
pub fn capture_screen() -> Result<Vec<u8>, String> {
    let d = connect()?;
    d.capture(0., 0., f64::from(d.width), f64::from(d.height))
}

/// A process's parent, from `/proc/<pid>/stat`.
pub fn parent(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // "pid (comm) state ppid …"; comm may hold spaces and parentheses.
    let rest = &stat[stat.rfind(')')? + 1..];
    rest.split_whitespace().nth(1)?.parse().ok()
}

pub fn alive(pid: u32) -> bool {
    std::path::Path::new(&format!("/proc/{pid}")).exists()
}

/// Ok when the X server takes fake input (XTEST).
pub fn input_ready() -> Result<(), String> {
    let d = connect()?;
    let xtest = d
        .conn
        .extension_information(x11rb::protocol::xtest::X11_EXTENSION_NAME)
        .map_err(x)?;
    match xtest {
        Some(_) => Ok(()),
        None => Err("the X server has no XTEST extension, so input can't be sent".into()),
    }
}

/// Whether `w`'s app has the keyboard: the window manager's active window
/// is `w` or another window of its process.
pub fn focused(w: &Window) -> bool {
    let Ok(d) = connect() else {
        return false;
    };
    let (Ok(active), Ok(pid)) = (d.atom("_NET_ACTIVE_WINDOW"), d.atom("_NET_WM_PID")) else {
        return false;
    };
    let first = |p: xproto::GetPropertyReply| p.value32().and_then(|mut v| v.next());
    let Some(id) = d.property(d.root, active, AtomEnum::WINDOW).and_then(first) else {
        return false;
    };
    u64::from(id) == w.id
        || (w.pid != 0 && d.property(id, pid, AtomEnum::CARDINAL).and_then(first) == Some(w.pid))
}

/// Ask the window manager to activate `w`, and raise it.
pub fn focus(w: &Window) -> Result<(), String> {
    let d = connect()?;
    let id = w.id as u32;
    let active = d.atom("_NET_ACTIVE_WINDOW")?;
    // Source 2: a pager or tool acting for the user, which WMs obey.
    let event = ClientMessageEvent::new(32, id, active, [2, 0, 0, 0, 0]);
    d.conn
        .send_event(
            false,
            d.root,
            EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
            event,
        )
        .map_err(x)?;
    d.conn
        .configure_window(id, &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE))
        .map_err(x)?;
    d.sync()?;
    std::thread::sleep(Duration::from_millis(100));
    // The window manager can ignore the request. Check the active window
    // it reports on the root before sending any XTEST events.
    let front = d
        .property(d.root, active, AtomEnum::WINDOW)
        .and_then(|p| p.value32()?.next());
    if front != Some(id) {
        return Err(super::FOCUS_FAILED.into());
    }
    Ok(())
}

pub fn click(w: &Window, x_: f64, y: f64, button: Button, count: u8) -> Result<(), String> {
    let d = connect()?;
    d.move_to(w, x_, y)?;
    let button = match button {
        Button::Left => 1,
        Button::Middle => 2,
        Button::Right => 3,
    };
    for _ in 0..count.max(1) {
        d.button(button)?;
    }
    d.sync()
}

/// Scroll by wheel notches (buttons 4 up, 5 down), one per ~100 px.
pub fn scroll(w: &Window, x_: f64, y: f64, dy: f64) -> Result<(), String> {
    let d = connect()?;
    d.move_to(w, x_, y)?;
    let button = if dy < 0. { 4 } else { 5 };
    let notches = (dy.abs() / 100.).round().max(1.) as u32;
    for _ in 0..notches {
        d.button(button)?;
    }
    d.sync()
}

/// The id the desktop-control blocklist knows the window's app by: its
/// executable's name. `None` when the window names no process.
pub fn app_id(w: &Window) -> Option<String> {
    if w.pid == 0 {
        return None;
    }
    let exe = std::fs::read_link(format!("/proc/{}/exe", w.pid)).ok()?;
    exe_name(&exe)
}

/// An executable's name from its `/proc/<pid>/exe` link, which reads
/// `… (deleted)` once a package upgrade replaced the file it runs.
fn exe_name(exe: &std::path::Path) -> Option<String> {
    let name = exe.file_name()?.to_string_lossy();
    Some(name.strip_suffix(" (deleted)").unwrap_or(&name).to_string())
}

pub fn type_text(_: &Window, text: &str) -> Result<(), String> {
    let d = connect()?;
    let keyboard = Keyboard::load(&d)?;
    for c in text.chars() {
        let sym = match c {
            '\n' | '\r' => 0xff0d,
            '\t' => 0xff09,
            c => char_keysym(c),
        };
        keyboard.tap(&d, sym, false)?;
    }
    d.sync()
}

/// Press `chord`'s modifiers and key, then release them in reverse.
pub fn key(_: &Window, chord: &Chord) -> Result<(), String> {
    let d = connect()?;
    let keyboard = Keyboard::load(&d)?;
    let m = chord.modifiers;
    let mut held = Vec::new();
    for (on, sym, name) in [
        (m.cmd, SUPER_L, "Super"),
        (m.ctrl, 0xffe3, "Control"),
        (m.alt, 0xffe9, "Alt"),
        (m.shift, SHIFT_L, "Shift"),
    ] {
        if on {
            let (code, _) = keyboard
                .find(sym)
                .ok_or_else(|| format!("the keyboard has no {name} key"))?;
            d.press(code, true)?;
            held.push(code);
        }
    }
    let sym = keysym(chord.key);
    let tapped = keyboard.tap(&d, sym, m.shift);
    for code in held.into_iter().rev() {
        d.press(code, false)?;
    }
    tapped?;
    d.sync()
}

pub(crate) fn keysym(key: Key) -> u32 {
    match key {
        Key::Char(c) => char_keysym(c),
        Key::Enter => 0xff0d,
        Key::Tab => 0xff09,
        Key::Escape => 0xff1b,
        Key::Backspace => 0xff08,
        Key::Delete => 0xffff,
        Key::Space => 0x20,
        Key::Left => 0xff51,
        Key::Up => 0xff52,
        Key::Right => 0xff53,
        Key::Down => 0xff54,
        Key::Home => 0xff50,
        Key::End => 0xff57,
        Key::PageUp => 0xff55,
        Key::PageDown => 0xff56,
        Key::F(n) => 0xffbe + u32::from(n.max(1)) - 1,
    }
}

const SHIFT_L: u32 = 0xffe1;
const SUPER_L: u32 = 0xffeb;

/// A character's keysym: Latin-1 as is, the rest as Unicode keysyms.
fn char_keysym(c: char) -> u32 {
    let cp = u32::from(c);
    if (0x20..=0x7e).contains(&cp) || (0xa0..=0xff).contains(&cp) {
        cp
    } else {
        0x0100_0000 + cp
    }
}

/// The server's keycode → keysyms table.
struct Keyboard {
    first: u8,
    per: usize,
    syms: Vec<u32>,
}

impl Keyboard {
    fn load(d: &Display) -> Result<Self, String> {
        let setup = d.conn.setup();
        let (first, last) = (setup.min_keycode, setup.max_keycode);
        let reply = d
            .conn
            .get_keyboard_mapping(first, last - first + 1)
            .map_err(x)?
            .reply()
            .map_err(x)?;
        Ok(Self {
            first,
            per: usize::from(reply.keysyms_per_keycode),
            syms: reply.keysyms,
        })
    }

    /// The keycode typing `sym`, and whether it needs Shift.
    fn find(&self, sym: u32) -> Option<(u8, bool)> {
        let per = self.per.max(1);
        (0..2).find_map(|level| {
            self.syms
                .chunks(per)
                .position(|row| row.get(level) == Some(&sym))
                .map(|i| (self.first + i as u8, level == 1))
        })
    }

    /// A keycode with no keysyms, free to borrow.
    fn spare(&self) -> Option<u8> {
        self.syms
            .chunks(self.per.max(1))
            .rposition(|row| row.iter().all(|s| *s == 0))
            .map(|i| self.first + i as u8)
    }

    /// Press and release the key typing `sym` (with Shift when its level
    /// needs it and `shifted` doesn't hold it already). A keysym the
    /// keyboard lacks goes on a spare keycode for the press.
    fn tap(&self, d: &Display, sym: u32, shifted: bool) -> Result<(), String> {
        if let Some((code, shift)) = self.find(sym) {
            let shift = match self.find(SHIFT_L) {
                Some((s, _)) if shift && !shifted => Some(s),
                _ => None,
            };
            if let Some(s) = shift {
                d.press(s, true)?;
            }
            d.press(code, true)?;
            d.press(code, false)?;
            if let Some(s) = shift {
                d.press(s, false)?;
            }
            return Ok(());
        }
        let code = self
            .spare()
            .ok_or_else(|| format!("no key types U+{sym:04X} and no keycode is free"))?;
        let per = self.per.max(1) as u8;
        d.conn
            .change_keyboard_mapping(1, code, per, &vec![sym; usize::from(per)])
            .map_err(x)?;
        d.sync()?;
        d.press(code, true)?;
        d.press(code, false)?;
        d.sync()?;
        // Apps read the new mapping lazily; restore it once they have.
        std::thread::sleep(Duration::from_millis(50));
        d.conn
            .change_keyboard_mapping(1, code, per, &vec![0; usize::from(per)])
            .map_err(x)?;
        d.sync()
    }
}

#[cfg(test)]
mod atspi_tests {
    use super::screen_role;
    use atspi::Role as Native;
    use gentle_core::screen_risk::Role;

    #[test]
    fn atspi_roles_map_to_screen_risk_roles() {
        for (native, has_entry, expected) in [
            (Native::Button, false, Role::Button),
            (Native::PushButtonMenu, false, Role::Button),
            (Native::ToggleButton, false, Role::Other),
            (Native::MenuItem, false, Role::MenuItem),
            (Native::CheckMenuItem, false, Role::MenuItem),
            (Native::RadioMenuItem, false, Role::MenuItem),
            (Native::Link, false, Role::Link),
            (Native::Entry, false, Role::TextField),
            (Native::Text, false, Role::TextField),
            (Native::PasswordText, false, Role::TextField),
            (Native::Editbar, false, Role::TextField),
            (Native::ComboBox, true, Role::TextField),
            (Native::ComboBox, false, Role::Other),
            (Native::Label, false, Role::Other),
            (Native::Frame, false, Role::Container),
            (Native::Window, false, Role::Container),
            (Native::Panel, false, Role::Container),
            (Native::Filler, false, Role::Container),
            (Native::ScrollPane, false, Role::Container),
            (Native::DocumentWeb, false, Role::Container),
            (Native::DocumentFrame, false, Role::Container),
        ] {
            assert_eq!(
                screen_role(native, has_entry),
                expected,
                "{native:?}, entry={has_entry}"
            );
        }
    }
}

#[cfg(test)]
mod app_id_tests {
    use super::*;

    fn window(pid: u32) -> Window {
        Window {
            id: 1,
            pid,
            app: "x".into(),
            title: String::new(),
            x: 0.,
            y: 0.,
            width: 1.,
            height: 1.,
        }
    }

    #[test]
    fn a_window_is_known_by_its_process_executable() {
        let me = std::env::current_exe().unwrap();
        let name = me.file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(app_id(&window(std::process::id())), Some(name));
    }

    #[test]
    fn an_executable_replaced_while_running_keeps_its_name() {
        let exe = std::path::Path::new("/usr/bin/keepassxc (deleted)");
        assert_eq!(exe_name(exe).as_deref(), Some("keepassxc"));
        assert_eq!(
            exe_name(std::path::Path::new("/usr/bin/firefox")).as_deref(),
            Some("firefox")
        );
    }

    #[test]
    fn a_window_without_a_process_has_no_id() {
        assert_eq!(app_id(&window(0)), None);
    }
}
