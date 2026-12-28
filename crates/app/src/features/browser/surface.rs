//! A web page drawn by the system's web view where GPUI lays this element
//! out. The browser card puts one in its body, the device panel one per
//! device tab and generative UI one per expanded HTML surface (sandboxed).
//! The native view sits above everything GPUI draws, so it hides while a
//! screen or a dialog covers the window, and it only exists while the
//! surface is shown: a hidden page costs no web process. A page an agent
//! drives keeps running out of sight, until the agent leaves it alone for
//! [`PARKED_PAGE_IDLE`]. A GPUI tooltip drawn over the page instead gets a
//! hole cut in the native view where it is drawn (see [`WebSurface::set_hole`]).

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use gentle_core::browser::{PARKED_PAGE_IDLE, Profile};

use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::{Sandbox, native, page_background, pump_interval};
use crate::shared::ui;

thread_local! {
    /// The GTK pump every live native view shares (see [`shared_pump`]).
    static PUMP: RefCell<Weak<Task<()>>> = const { RefCell::new(Weak::new()) };
}

/// A share of the one GTK pump: the first live view starts it, dropping the
/// last share stops it. One loop serves every view, so its cost doesn't
/// grow with the cards and device tabs open.
fn shared_pump(cx: &App) -> Rc<Task<()>> {
    PUMP.with(|pump| {
        if let Some(task) = pump.borrow().upgrade() {
            return task;
        }
        let task = Rc::new(cx.spawn(async move |cx| {
            loop {
                let app_active = cx.update(|cx| cx.active_window().is_some());
                // Only asked while no window is active: it costs a round trip.
                let every = pump_interval(app_active, !app_active && native::page_focused());
                cx.background_executor().timer(every).await;
                crate::shared::diagnostics::tick();
                native::pump();
            }
        }));
        *pump.borrow_mut() = Rc::downgrade(&task);
        task
    })
}

pub struct WebSurface {
    url: String,
    /// Runs before the page's own scripts, on every load.
    script: Option<String>,
    /// Set for a page the app serves itself, locked down (see [`Sandbox`]).
    sandbox: Option<Sandbox>,
    /// Where the page keeps its cookies and storage.
    profile: Profile,
    /// An agent drives it: out of sight it keeps its native view (and its
    /// page) instead of dropping them.
    live: bool,
    /// A screen covers the window: the native view must not show over it.
    covered: bool,
    /// Where the native view is cut open, in the page's own coordinates (see
    /// [`Self::set_hole`]).
    hole: Option<Hole>,
    /// The native view holds `hole`: it was cut (or closed) there, or there
    /// is no view (a view built later cuts it as it is placed). False after a
    /// cut or close that failed, which the next request retries.
    hole_settled: bool,
    /// The native view could not cut `hole` (or close the one it has): it
    /// hides instead until that succeeds or the hole is gone.
    hole_refused: bool,
    /// Not on screen (the card is in the tray, the tab isn't active): no
    /// native view exists, unless it is live.
    hidden: bool,
    /// The native web view, created after the surface is first laid out.
    view: Option<native::NativeView>,
    /// A headless window cannot host a system web view. Record the placement
    /// calls at that boundary instead, including their visibility argument.
    #[cfg(test)]
    pub(crate) placements: Option<Rc<std::cell::Cell<(usize, bool)>>>,
    /// How many holes reached the (recorded) native view, and whether it
    /// refuses them, as a system without the API would.
    #[cfg(test)]
    pub(crate) holes: (usize, bool),
    /// The size the recorded native view was last placed at: a new one
    /// re-cuts the hole, as a real view does.
    #[cfg(test)]
    placed_size: Option<gpui_kit::Size<Pixels>>,
    /// The view is being built (see `place`).
    creating: bool,
    failed: Option<String>,
    /// This view's share of the GTK pump while a native view exists (Linux).
    _pump: Option<Rc<Task<()>>>,
    /// Ends the native view of a driven page out of sight once no operation
    /// reached it for [`PARKED_PAGE_IDLE`] (see [`Self::park`]).
    _parking: Option<Task<()>>,
    /// Re-places the view when the window moves (Windows hosts it in a popup
    /// positioned in screen coordinates).
    _window_moves: Option<Subscription>,
    /// Where new-window requests (`target="_blank"`) go; see
    /// [`Self::follow_popups`].
    popups: Option<super::Popups>,
    /// Where Esc the page didn't use goes; see [`Self::relay_escape`].
    escapes: Option<super::Escapes>,
    #[cfg(target_os = "macos")]
    pub(super) pane_leader: super::PaneLeaderSlot,
}

/// True when the native view cut (or closed) the hole; otherwise says why,
/// and the page hides instead while the hole lasts.
fn made_or_said(cut: Result<(), String>) -> bool {
    cut.inspect_err(|error| {
        eprintln!("gentle-shell-gpui: the page could not be cut open for a tooltip: {error}")
    })
    .is_ok()
}

/// The size a page out of sight is laid out at (an agent's parked page).
const PARKED: (f32, f32) = (1280., 800.);

/// `url` as the native view may load it (see
/// [`gentle_core::web::loadable_url`]); says why when it may not.
fn loadable(url: &str) -> Option<String> {
    let page = gentle_core::web::loadable_url(url);
    if page.is_none() {
        eprintln!("gentle-shell-gpui: the browser won't load {url:?}: it isn't a valid URL");
    }
    page
}

impl WebSurface {
    pub fn new(url: String, script: Option<String>) -> Self {
        Self {
            url,
            script,
            sandbox: None,
            profile: Profile::Shared,
            live: false,
            covered: false,
            hole: None,
            hole_settled: true,
            hole_refused: false,
            hidden: false,
            view: None,
            #[cfg(test)]
            placements: None,
            #[cfg(test)]
            holes: (0, false),
            #[cfg(test)]
            placed_size: None,
            creating: false,
            failed: None,
            _pump: None,
            _parking: None,
            _window_moves: None,
            popups: None,
            escapes: None,
            #[cfg(target_os = "macos")]
            pane_leader: Default::default(),
        }
    }

    /// Send what the page asks to open in a new window (`target="_blank"`,
    /// `window.open`) to `popups`: the browser card loads it in place, as it
    /// has no other window and an agent following a link must land somewhere
    /// it can see. Takes effect on the next native view.
    pub fn follow_popups(&mut self, popups: super::Popups) {
        self.popups = Some(popups);
    }

    /// What the native view does when the page asks for a new window, for
    /// tests (a headless window has no native view).
    #[cfg(test)]
    pub(crate) fn request_popup(&self, url: &str) {
        if let Some(popups) = &self.popups {
            let _ = popups.try_send(url.to_string());
        }
    }

    /// Send Esc the page didn't use to `escapes` (the browser card restores
    /// itself): the web view keeps the keyboard, so it never reaches the
    /// app otherwise. Takes effect on the next native view.
    pub fn relay_escape(&mut self, escapes: super::Escapes) {
        self.escapes = Some(escapes);
    }

    /// Bind (or rebind) the page's pane leader: the live native view, if
    /// any, watches the page now; later views do when they are built.
    #[cfg(target_os = "macos")]
    pub(super) fn set_pane_leader(&mut self, leader: super::PaneLeader) {
        *self.pane_leader.borrow_mut() = Some(leader);
        if let Some(view) = self.view.as_mut() {
            view.watch_pane_leader(self.pane_leader.clone());
        }
    }

    /// The page has the keyboard (it was clicked).
    pub fn has_keyboard(&self) -> bool {
        self.view.as_ref().is_some_and(|view| view.has_keyboard())
    }

    /// An isolated page served by `sandbox`, starting at `url` (one of its
    /// [`super::sandbox_url`]s).
    pub fn sandboxed(url: String, sandbox: Sandbox) -> Self {
        Self {
            sandbox: Some(sandbox),
            ..Self::new(url, None)
        }
    }

    pub fn profile(&self) -> &Profile {
        &self.profile
    }

    /// Keep the page's data in `profile`: a different one starts the page
    /// again in that store.
    pub fn set_profile(&mut self, profile: Profile, cx: &mut Context<Self>) {
        if self.profile != profile {
            self.profile = profile;
            self.view = None;
            self.forget_hole_state();
            self._pump = None;
            self.failed = None;
            cx.notify();
        }
    }

    /// While live, hiding keeps the page running out of sight.
    pub fn set_live(&mut self, live: bool, cx: &mut Context<Self>) {
        self.live = live;
        if !live && self.hidden {
            self.hide(cx);
        }
    }

    /// The page runs: its native view exists.
    pub fn is_running(&self) -> bool {
        self.view.is_some()
    }

    /// Make sure the page runs, even out of sight (an agent drives it): a
    /// view is built at [`PARKED`] size when none exists. Every agent
    /// operation starts here, so out of sight it restarts the parking time.
    pub fn ensure_running(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.hidden {
            self.park(cx);
        }
        if self.view.is_some() || self.creating || self.failed.is_some() {
            return;
        }
        let (w, h) = PARKED;
        self.build(
            Bounds::new(point(px(0.), px(0.)), size(px(w), px(h))),
            false,
            window,
            cx,
        );
    }

    /// Why the page can't run, if it can't.
    pub fn failure(&self) -> Option<&str> {
        self.failed.as_deref()
    }

    /// Run `script`; `done` gets its value as JSON. False when no view runs.
    pub fn evaluate_with(&self, script: &str, done: impl Fn(String) + Send + 'static) -> bool {
        match &self.view {
            Some(view) => {
                view.evaluate_with(script, done);
                true
            }
            None => false,
        }
    }

    /// A PNG of the page; false when no view runs.
    pub fn screenshot(&self, done: super::Shot) -> bool {
        match &self.view {
            Some(view) => {
                view.screenshot(done);
                true
            }
            None => false,
        }
    }

    /// Forget the profile's website data (signs the page out).
    pub fn clear_data(&mut self, cx: &mut Context<Self>) {
        if let Some(view) = &self.view {
            view.clear_data();
            view.reload();
        }
        cx.notify();
    }

    /// Run `script` in the page, if its view exists (nothing otherwise: a
    /// view built later loads the page afresh).
    pub fn evaluate(&self, script: &str) {
        if let Some(view) = &self.view {
            view.evaluate(script);
        }
    }

    /// The page went to `url` by itself (an agent's click, a redirect): a
    /// view built later starts there instead of where it was last sent.
    pub fn follow(&mut self, url: String) {
        self.url = url;
    }

    /// Show `url`, or reload when it is already showing. A URL no web view
    /// can parse keeps the current page.
    pub fn navigate(&mut self, url: String, cx: &mut Context<Self>) {
        let Some(page) = loadable(&url) else { return };
        if let Some(view) = &self.view {
            if url == self.url {
                view.reload();
            } else {
                view.load_url(&page);
            }
        }
        self.url = url;
        cx.notify();
    }

    /// Load `url` even when it is the address showing (an agent's `goto`
    /// after a form posted there, a link opening in a new window): a
    /// fresh GET, not a reload. A URL no web view can parse keeps the
    /// current page.
    pub fn load(&mut self, url: String, cx: &mut Context<Self>) {
        let Some(page) = loadable(&url) else { return };
        if let Some(view) = &self.view {
            view.load_url(&page);
        }
        self.url = url;
        cx.notify();
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        if let Some(view) = &self.view {
            view.reload();
        }
        cx.notify();
    }

    /// Something opened or closed over the page (a screen, a dialog), or
    /// its element stopped being drawn (another tab). Covering hides the
    /// native view right away, without waiting for a frame that may never
    /// draw this element; uncovering shows it at the next placement.
    pub fn set_covered(&mut self, covered: bool, cx: &mut Context<Self>) {
        if self.covered != covered {
            self.covered = covered;
            if covered && let Some(view) = &mut self.view {
                view.conceal();
            }
            cx.notify();
        }
    }

    #[cfg(test)]
    pub(crate) fn is_covered(&self) -> bool {
        self.covered
    }

    /// A GPUI element (a rail's tooltip) is drawn over `hole` of the page, in
    /// the page's own coordinates (see [`page_hole`]); `None` once it is
    /// gone. The native view, which would cover it, is cut open there so the
    /// element shows through while the rest of the page stays. Only a change
    /// reaches the native view, so this may be called every frame. A system
    /// that can't cut the hole hides the page instead while it lasts.
    pub fn set_hole(&mut self, hole: Option<Hole>, cx: &mut Context<Self>) {
        // A cut or close that failed is retried by the next request, even an
        // unchanged one; a request the view already holds goes no further.
        if self.hole == hole && self.hole_settled {
            return;
        }
        self.hole = hole;
        // Forwarded even for no hole: after a failed cut the native view may
        // still keep that request, and would cut it at a later placement.
        let made = self.cut_hole();
        self.hole_settled = made;
        if native::HOLE_NEEDS_FRAME && self.view.is_some() {
            // GPUI draws again what the hole now shows (Linux).
            cx.notify();
        }
        self.refuse_hole(!made, cx);
    }

    /// A cut (or close) that failed hides the page, so no missing or stale
    /// hole shows; one that worked shows it again at the next placement.
    fn refuse_hole(&mut self, refused: bool, cx: &mut Context<Self>) {
        if refused {
            self.hole_settled = false;
            if let Some(view) = &mut self.view {
                view.conceal();
            }
        }
        if self.hole_refused != refused {
            self.hole_refused = refused;
            cx.notify();
        }
    }

    /// The native view is gone: a refusal was its own, and the view built
    /// next cuts [`Self::hole`] as it is placed.
    fn forget_hole_state(&mut self) {
        self.hole_settled = true;
        self.hole_refused = false;
    }

    /// Cut [`Self::hole`] in the native view; true when it is cut (or there
    /// is no view yet: a view built later cuts it as it is placed).
    fn cut_hole(&mut self) -> bool {
        #[cfg(test)]
        if self.placements.is_some() {
            self.holes.0 += 1;
            return !self.holes.1;
        }
        match &mut self.view {
            Some(view) => made_or_said(view.set_hole(self.hole)),
            None => true,
        }
    }

    #[cfg(test)]
    pub(crate) fn hole(&self) -> Option<Hole> {
        self.hole
    }

    /// Off screen: drop the native view, and the web process behind it,
    /// unless an agent drives the page (then it only hides, see
    /// [`Self::park`]). Showing it again builds a fresh view on the current
    /// URL.
    pub fn hide(&mut self, cx: &mut Context<Self>) {
        self.hidden = true;
        if self.live {
            if let Some(view) = &mut self.view {
                view.conceal();
            }
            self.park(cx);
        } else {
            self.view = None;
            self.forget_hole_state();
            self._pump = None;
            self._parking = None;
        }
        cx.notify();
    }

    pub fn show(&mut self, cx: &mut Context<Self>) {
        self.hidden = false;
        self._parking = None;
        cx.notify();
    }

    /// A driven page out of sight keeps its web process only while its
    /// agent uses it: [`PARKED_PAGE_IDLE`] after now (the last operation, or
    /// the moment it left the screen) with nothing else reaching it, the view
    /// goes. Agents seldom `release` or `close` what they opened, and a
    /// forgotten page's process can grow to gigabytes. The page stays driven
    /// and keeps its address: the next operation builds a fresh view there.
    fn park(&mut self, cx: &mut Context<Self>) {
        self._parking = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PARKED_PAGE_IDLE).await;
            let _ = this.update(cx, |surface, cx| {
                if surface.hidden && surface.view.take().is_some() {
                    surface.forget_hole_state();
                    surface._pump = None;
                    cx.notify();
                }
            });
        }));
    }

    /// Place the native view over this element. The first call builds it in
    /// a task instead: that runs outside GPUI's update, which matters because
    /// WebView2 pumps the thread's messages while it starts and GPUI's window
    /// procedure would re-enter a borrowed window and abort the app.
    fn place(&mut self, bounds: Bounds<Pixels>, window: &Window, cx: &mut Context<Self>) {
        if self.failed.is_some() || self.creating || self.hidden {
            return;
        }
        let visible = !self.covered && !self.hole_refused;
        #[cfg(test)]
        if let Some(placements) = &self.placements {
            placements.set((placements.get().0 + 1, visible));
            // A resized view re-cuts its hole, as `NativeView::place` does.
            if self
                .placed_size
                .replace(bounds.size)
                .is_some_and(|s| s != bounds.size)
                && self.hole.is_some()
                && !self.cut_hole()
            {
                self.refuse_hole(true, cx);
            }
            return;
        }
        if let Some(view) = &mut self.view {
            // A hole re-cut for a new size that fails hides the page, as
            // `set_hole` does.
            if !made_or_said(view.place(window, bounds, visible)) {
                self.refuse_hole(true, cx);
            }
            return;
        }
        self.build(bounds, true, window, cx);
    }

    /// Build the native view in a task, then place it at `bounds` (shown when
    /// `shown`, the next frame places a shown one anyway).
    fn build(
        &mut self,
        bounds: Bounds<Pixels>,
        shown: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let host = match native::host(window) {
            Ok(host) => host,
            Err(error) => {
                self.failed = Some(error);
                cx.notify();
                return;
            }
        };
        self.creating = true;
        let url = self.url.clone();
        // A page no web view can parse opens blank; its address stays.
        let page = loadable(&url).unwrap_or_else(|| "about:blank".into());
        let script = self.script.clone();
        let sandbox = self.sandbox.clone();
        let profile = self.profile.clone();
        let relays = super::Relays {
            popups: self.popups.clone(),
            escapes: self.escapes.clone(),
        };
        let background = page_background();
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let view = native::NativeView::new(
                host,
                &page,
                background,
                script.as_deref(),
                sandbox.as_ref(),
                &profile,
                relays,
            );
            // A surface dropped meanwhile drops the view, and its popup with
            // it; one hidden meanwhile (and not driven) drops it right here.
            let _ = handle.update(cx, |_, window, cx| {
                let _ = this.update(cx, |surface, cx| {
                    surface.creating = false;
                    if surface.hidden && !surface.live {
                        return;
                    }
                    match view {
                        Ok(mut view) => {
                            #[cfg(target_os = "macos")]
                            if surface.pane_leader.borrow().is_some() {
                                view.watch_pane_leader(surface.pane_leader.clone());
                            }
                            // The page moved on while the view was starting.
                            if surface.url != url
                                && let Some(page) = loadable(&surface.url)
                            {
                                view.load_url(&page);
                            }
                            // Placing it cuts the hole a tooltip over the page
                            // needs, if any (a refusal hides the page).
                            if surface.hole.is_some() && !made_or_said(view.set_hole(surface.hole))
                            {
                                surface.hole_settled = false;
                                surface.hole_refused = true;
                            }
                            // A parked page gets its size right away; a shown
                            // one is placed by the next frame.
                            if !shown && !made_or_said(view.place(window, bounds, false)) {
                                surface.hole_settled = false;
                                surface.hole_refused = true;
                            }
                            surface.view = Some(view);
                            // GTK's loop only needs pumping while a view
                            // exists; `hide` drops the pump with the view.
                            if native::NEEDS_PUMP {
                                surface._pump = Some(shared_pump(cx));
                            }
                        }
                        Err(error) => surface.failed = Some(error),
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }
}

impl Render for WebSurface {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self._window_moves.is_none() {
            self._window_moves = Some(cx.observe_window_bounds(window, |_, _, cx| cx.notify()));
        }
        let this = cx.entity();
        let note = self.failed.clone();
        let built = self.view.is_some();
        #[cfg(test)]
        let built = built || self.placements.is_some();
        let place = move |bounds, window: &mut Window, cx: &mut App| {
            this.update(cx, |surface, cx| surface.place(bounds, window, cx));
        };
        let placement = if built {
            // Paint after the workspace's coverage pass: the last frame of a
            // dismissed tooltip or dialog must itself reveal this live view.
            canvas(
                |_, _, _| {},
                move |bounds, _, window, cx| place(bounds, window, cx),
            )
        } else {
            // Start the initial build during layout as before. Its completion
            // (or a host error) notifies the element to render the result.
            canvas(place, |_, _, _, _| {})
        };
        div()
            .size_full()
            .relative()
            .child(placement.absolute().inset_0())
            .when_some(note, |d, note| {
                d.child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .p_4()
                        .text_size(rems(12. / 16.))
                        .text_color(ui::muted())
                        .child(note),
                )
            })
    }
}

/// Where a page is cut open for a GPUI element drawn over it (see
/// [`WebSurface::set_hole`]): a rounded rect in the page's own coordinates.
/// It may run past the page's edges; the native view's own edges clip it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hole {
    pub bounds: Bounds<Pixels>,
    /// Corner radius, at most half the hole's width and height.
    pub radius: Pixels,
}

/// The hole `page` (window coordinates) needs for a tooltip box drawn over
/// it at `over` (window coordinates) with corners of `radius`: exactly that
/// box, in the page's coordinates. `None` when they don't overlap.
pub(crate) fn page_hole(
    over: Bounds<Pixels>,
    radius: Pixels,
    page: Bounds<Pixels>,
) -> Option<Hole> {
    if !over.intersects(&page) {
        return None;
    }
    let half = over.size.width.min(over.size.height).as_f32() / 2.;
    Some(Hole {
        bounds: Bounds::new(
            point(over.origin.x - page.origin.x, over.origin.y - page.origin.y),
            over.size,
        ),
        radius: px(radius.as_f32().clamp(0., half.max(0.))),
    })
}

/// A [`Hole`] in a native view's pixels: edges and radius rounded the way
/// GPUI snaps what it draws, so the hole meets the tooltip's own edges.
#[cfg(any(test, not(target_os = "macos")))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct DeviceHole {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    /// At most half the width and height.
    pub radius: i32,
}

/// `hole` at `scale` native pixels per logical px.
#[cfg(any(test, not(target_os = "macos")))]
pub(crate) fn device_hole(hole: Hole, scale: f32) -> DeviceHole {
    let b = hole.bounds;
    let at = |v: f32| (v * scale).round() as i32;
    let (left, top) = (at(b.origin.x.as_f32()), at(b.origin.y.as_f32()));
    let right = at((b.origin.x + b.size.width).as_f32()).max(left);
    let bottom = at((b.origin.y + b.size.height).as_f32()).max(top);
    let half = (right - left).min(bottom - top) / 2;
    DeviceHole {
        left,
        top,
        right,
        bottom,
        radius: at(hole.radius.as_f32()).clamp(0, half),
    }
}

/// `hole` as rows of rectangles `(x, y, width, height)` for a toolkit whose
/// regions are rectangles only (cairo's, on Linux): each corner steps in a
/// row at a time, a pixel kept where its center is inside the corner's
/// circle; rows with the same inset share a rectangle (a radius of `r` makes
/// at most `2r + 1` of them).
#[cfg(any(test, target_os = "linux"))]
pub(crate) fn rounded_bands(hole: DeviceHole) -> Vec<(i32, i32, i32, i32)> {
    let DeviceHole {
        left,
        top,
        right,
        bottom,
        radius,
    } = hole;
    let r = radius as f32;
    // How far row `y` steps in from each side.
    let inset = |y: i32| {
        let from_edge = (y - top).min(bottom - 1 - y);
        if from_edge >= radius {
            return 0;
        }
        let dy = r - from_edge as f32 - 0.5;
        ((r - (r * r - dy * dy).max(0.).sqrt() - 0.5).ceil() as i32).max(0)
    };
    let mut bands: Vec<(i32, i32, i32, i32)> = Vec::new();
    let mut last = None;
    for y in top..bottom {
        let step = inset(y);
        match bands.last_mut() {
            Some(band) if last == Some(step) => band.3 += 1,
            _ => bands.push((left + step, y, right - left - 2 * step, 1)),
        }
        last = Some(step);
    }
    bands.retain(|band| band.2 > 0);
    bands
}

#[cfg(test)]
mod tests {
    use super::{DeviceHole, Hole, WebSurface, device_hole, page_hole, rounded_bands};
    use gpui_kit::{
        AppContext as _, Bounds, Pixels, TestAppContext, VisualTestContext, point, px, size,
    };
    use std::rc::Rc;

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }

    fn hole(x: f32, y: f32, w: f32, h: f32, radius: f32) -> Option<Hole> {
        Some(Hole {
            bounds: rect(x, y, w, h),
            radius: px(radius),
        })
    }

    #[test]
    fn a_tooltip_clear_of_the_page_makes_no_hole() {
        let page = rect(100., 40., 800., 500.);
        assert_eq!(page_hole(rect(910., 60., 80., 22.), px(6.), page), None);
        // Touching its edge is no overlap.
        assert_eq!(page_hole(rect(900., 60., 80., 22.), px(6.), page), None);
        assert_eq!(page_hole(rect(300., 540., 80., 22.), px(6.), page), None);
    }

    /// The hole is the tooltip's box exactly, in the page's coordinates,
    /// with its corner radius; where the box runs past the page the view's
    /// own edge clips it, so its corners there stay square on screen.
    #[test]
    fn a_hole_is_the_tooltip_box_in_page_coordinates() {
        let page = rect(100., 40., 800., 500.);
        assert_eq!(
            page_hole(rect(850.5, 60.25, 90., 22.), px(6.), page),
            hole(750.5, 20.25, 90., 22., 6.)
        );
        assert_eq!(
            page_hole(rect(300., 100., 80., 22.), px(6.), page),
            hole(200., 60., 80., 22., 6.)
        );
    }

    /// The radius never exceeds half the hole's width or height.
    #[test]
    fn a_hole_radius_fits_the_hole() {
        let page = rect(0., 0., 800., 500.);
        assert_eq!(
            page_hole(rect(10., 10., 40., 6.), px(6.), page),
            hole(10., 10., 40., 6., 3.)
        );
        assert_eq!(
            page_hole(rect(10., 10., 5., 30.), px(6.), page),
            hole(10., 10., 5., 30., 2.5)
        );
        assert_eq!(
            page_hole(rect(10., 10., 40., 30.), px(-1.), page),
            hole(10., 10., 40., 30., 0.)
        );
    }

    /// Logical px become device pixels once, at the window's scale (2 on a
    /// Retina display), rounded as GPUI snaps edges.
    #[test]
    fn a_device_hole_is_scaled_once() {
        let h = hole(750.5, 20.25, 90., 22., 6.).unwrap();
        let at = |left, top, right, bottom, radius| DeviceHole {
            left,
            top,
            right,
            bottom,
            radius,
        };
        assert_eq!(device_hole(h, 2.), at(1501, 41, 1681, 85, 12));
        assert_eq!(device_hole(h, 1.), at(751, 20, 841, 42, 6));
        assert_eq!(device_hole(h, 1.5), at(1126, 30, 1261, 63, 9));
        // Rounding never leaves the radius past half the pixel size.
        let small = hole(0., 0., 3., 3., 1.5).unwrap();
        assert_eq!(device_hole(small, 1.), at(0, 0, 3, 3, 1));
    }

    /// Rectangles that make up a rounded hole: corners step in a row at a
    /// time, rows sharing an inset share a rectangle.
    #[test]
    fn rounded_bands_step_the_corners() {
        let at = |left, top, right, bottom, radius| DeviceHole {
            left,
            top,
            right,
            bottom,
            radius,
        };
        assert_eq!(
            rounded_bands(at(10, 20, 30, 30, 4)),
            vec![
                (12, 20, 16, 1),
                (11, 21, 18, 1),
                (10, 22, 20, 6),
                (11, 28, 18, 1),
                (12, 29, 16, 1),
            ]
        );
        assert_eq!(rounded_bands(at(10, 20, 30, 30, 0)), vec![(10, 20, 20, 10)]);
        assert_eq!(rounded_bands(at(10, 20, 10, 30, 0)), vec![]);
    }

    /// A hole reaches the native view only when it changes, and a view that
    /// can't cut one hides the page until the hole is gone.
    #[gpui::test]
    fn a_hole_reaches_the_view_once_and_a_refused_one_hides_the_page(cx: &mut TestAppContext) {
        let placements: Rc<std::cell::Cell<(usize, bool)>> = Rc::default();
        let surface = cx.new(|_| {
            let mut surface = WebSurface::new("http://127.0.0.1:1/".into(), None);
            surface.placements = Some(placements.clone());
            surface
        });
        let window = cx.add_empty_window();
        let place = |window: &mut VisualTestContext| {
            window.update(|window, cx| {
                surface.update(cx, |s, cx| s.place(rect(0., 0., 400., 300.), window, cx))
            });
            placements.get().1
        };
        let hole = hole(10., 10., 40., 20., 4.);
        surface.update(window, |s, cx| {
            s.set_hole(hole, cx);
            s.set_hole(hole, cx);
        });
        assert_eq!(surface.read_with(window, |s, _| s.holes.0), 1);
        assert!(place(window), "a cut page stays visible");
        surface.update(window, |s, cx| s.set_hole(None, cx));
        assert_eq!(
            surface.read_with(window, |s, _| (s.holes.0, s.hole())),
            (2, None)
        );

        surface.update(window, |s, cx| {
            s.holes.1 = true;
            s.set_hole(hole, cx);
        });
        assert!(!place(window), "a page that can't be cut hides");
        surface.update(window, |s, cx| {
            s.holes.1 = false;
            s.set_hole(None, cx);
        });
        assert!(place(window), "and shows again once the tooltip is gone");
    }

    /// A cut that failed may still be held by the native view, so a dismissed
    /// tooltip forwards the close; while that close fails, the page stays
    /// hidden.
    #[gpui::test]
    fn a_failed_cut_is_closed_when_the_tooltip_goes(cx: &mut TestAppContext) {
        let placements: Rc<std::cell::Cell<(usize, bool)>> = Rc::default();
        let surface = cx.new(|_| {
            let mut surface = WebSurface::new("http://127.0.0.1:1/".into(), None);
            surface.placements = Some(placements.clone());
            surface
        });
        let window = cx.add_empty_window();
        let place = |window: &mut VisualTestContext| {
            window.update(|window, cx| {
                surface.update(cx, |s, cx| s.place(rect(0., 0., 400., 300.), window, cx))
            });
            placements.get().1
        };
        surface.update(window, |s, cx| {
            s.holes.1 = true;
            s.set_hole(hole(10., 10., 40., 20., 4.), cx);
            s.set_hole(None, cx);
        });
        assert_eq!(
            surface.read_with(window, |s, _| s.holes.0),
            2,
            "the close reaches the view"
        );
        assert!(!place(window), "a close that fails keeps the page hidden");
        surface.update(window, |s, cx| {
            s.holes.1 = false;
            s.set_hole(None, cx);
        });
        assert_eq!(surface.read_with(window, |s, _| s.holes.0), 3);
        assert!(place(window), "and the page shows once it is closed");
    }

    /// A view dropped off screen takes its refusal with it: the page built
    /// when it shows again isn't kept hidden by it.
    #[gpui::test]
    fn a_dropped_view_forgets_its_refusal(cx: &mut TestAppContext) {
        let placements: Rc<std::cell::Cell<(usize, bool)>> = Rc::default();
        let surface = cx.new(|_| {
            let mut surface = WebSurface::new("http://127.0.0.1:1/".into(), None);
            surface.placements = Some(placements.clone());
            surface
        });
        let window = cx.add_empty_window();
        surface.update(window, |s, cx| {
            s.set_hole(hole(10., 10., 40., 20., 4.), cx);
            s.holes.1 = true;
            s.set_hole(None, cx);
            s.hide(cx);
            s.holes.1 = false;
            s.show(cx);
        });
        window.update(|window, cx| {
            surface.update(cx, |s, cx| s.place(rect(0., 0., 400., 300.), window, cx))
        });
        assert!(placements.get().1, "the new page shows");
    }

    /// Closing a hole that fails keeps the page hidden (no stale hole shows)
    /// and is retried by the next request for no hole.
    #[gpui::test]
    fn a_failed_close_hides_the_page_and_is_retried(cx: &mut TestAppContext) {
        let placements: Rc<std::cell::Cell<(usize, bool)>> = Rc::default();
        let surface = cx.new(|_| {
            let mut surface = WebSurface::new("http://127.0.0.1:1/".into(), None);
            surface.placements = Some(placements.clone());
            surface
        });
        let window = cx.add_empty_window();
        let place = |window: &mut VisualTestContext| {
            window.update(|window, cx| {
                surface.update(cx, |s, cx| s.place(rect(0., 0., 400., 300.), window, cx))
            });
            placements.get().1
        };
        let hole = hole(10., 10., 40., 20., 4.);
        surface.update(window, |s, cx| s.set_hole(hole, cx));
        surface.update(window, |s, cx| {
            s.holes.1 = true;
            s.set_hole(None, cx);
        });
        assert!(
            !place(window),
            "a hole that couldn't be closed hides the page"
        );
        let tries = surface.read_with(window, |s, _| s.holes.0);
        surface.update(window, |s, cx| {
            s.holes.1 = false;
            s.set_hole(None, cx);
        });
        assert_eq!(
            surface.read_with(window, |s, _| s.holes.0),
            tries + 1,
            "the close is tried again"
        );
        assert!(place(window), "and the page shows once it is closed");
        surface.update(window, |s, cx| s.set_hole(None, cx));
        assert_eq!(
            surface.read_with(window, |s, _| s.holes.0),
            tries + 1,
            "nothing left to close"
        );
    }

    /// A hole re-cut for a new page size that fails hides the page, as a
    /// refused cut does, instead of leaving it shown without its hole.
    #[gpui::test]
    fn a_failed_recut_on_resize_hides_the_page(cx: &mut TestAppContext) {
        let placements: Rc<std::cell::Cell<(usize, bool)>> = Rc::default();
        let surface = cx.new(|_| {
            let mut surface = WebSurface::new("http://127.0.0.1:1/".into(), None);
            surface.placements = Some(placements.clone());
            surface
        });
        let window = cx.add_empty_window();
        let place = |window: &mut VisualTestContext, w: f32| {
            window.update(|window, cx| {
                surface.update(cx, |s, cx| s.place(rect(0., 0., w, 300.), window, cx))
            });
            placements.get().1
        };
        surface.update(window, |s, cx| s.set_hole(hole(10., 10., 40., 20., 4.), cx));
        assert!(place(window, 400.));
        surface.update(window, |s, _| s.holes.1 = true);
        place(window, 500.);
        assert!(!place(window, 500.), "the resized page hides");
    }
}
