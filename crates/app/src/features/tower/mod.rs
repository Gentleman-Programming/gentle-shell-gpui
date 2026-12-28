//! Gentle Tower in a tab. Gentle Shell's Tower is a local web app that draws
//! every open session as a floor of its project's building (tasks, talk,
//! artifacts, Engram, cost, permissions). The tab runs `gentle-shell tower
//! --no-open --json` while it exists and shows the page it serves in the
//! app's web view; the app's own agents already publish their floors.
//! `/gentle:tower` opens this tab instead of the system browser.
//!
//! `--json` (Gentle Shell 5.0.0 on) prints one `gentle-shell.tower/v1` line
//! with the URL. Support is detected by trying it: an older Shell refuses the
//! flag as an unknown argument before starting anything, and the tab then
//! runs it again without the flag and reads the `Gentle Tower: <url>` text,
//! as before. The refusal is remembered until the app quits, so an older
//! Shell costs that one extra start once.

use crate::shared::button::ActionButton;
use std::cell::Cell;
use std::io::{BufRead as _, BufReader, Read as _};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

use gentle_core::tower::{ready_url, refused_json_flag};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::features::browser::{Hole, WebSurface, page_hole};
use crate::features::setup::Words;
use crate::shared::language;
use crate::shared::ui;

/// A Shell refused `tower --json` (older than 5.0.0): later starts in this
/// run go straight to the text output.
static JSON_REFUSED: AtomicBool = AtomicBool::new(false);

enum State {
    Starting,
    Ready(Entity<WebSurface>),
    /// Building the web app Gentle Shell shipped without; the latest line.
    Building(String),
    Failed(String),
}

/// The running `gentle-shell tower`. Closing its input stops it: the app
/// quitting or crashing closes it too, so no server outlives the app.
struct Server {
    child: Child,
    stdin: Option<ChildStdin>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stdin.take();
        if cfg!(not(unix)) {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}

/// `sh` that runs its arguments in the background, stops them once its
/// stdin closes (a watcher off the output pipes, so they close when the
/// server ends), and exits with them.
const TIED: &str = concat!(
    r#"exec 3<&0; "$@" <&- & child=$!; "#,
    r#"{ read -r _ <&3; kill "$child"; } >/dev/null 2>&1 & "#,
    r#"wait "$child""#,
);

/// `command` run so that it ends when its input closes. Unix wraps it in
/// [`TIED`]; Windows ends it on drop.
fn tied_to_stdin(command: Command) -> Command {
    if cfg!(not(unix)) {
        return command;
    }
    let mut tied = Command::new("/bin/sh");
    tied.arg("-c")
        .arg(TIED)
        .arg("sh")
        .arg(command.get_program())
        .args(command.get_args());
    if let Some(dir) = command.get_current_dir() {
        tied.current_dir(dir);
    }
    for (key, value) in command.get_envs() {
        match value {
            Some(value) => tied.env(key, value),
            None => tied.env_remove(key),
        };
    }
    tied
}

/// Reads `pipe` to its end on a thread of its own, so the server never
/// blocks writing to it.
fn drain(pipe: impl std::io::Read + Send + 'static) {
    std::thread::spawn(move || std::io::copy(&mut { pipe }, &mut std::io::sink()));
}

/// Starts the server for `cwd` and waits for its URL (blocking: run off the
/// main thread): with `--json` unless a Shell refused it before, and again
/// without it when this one refuses it.
fn start(cwd: PathBuf) -> Result<(Server, String), String> {
    if !JSON_REFUSED.load(Ordering::Relaxed) {
        match serve(&cwd, true) {
            Err(why) if refused_json_flag(&why) => JSON_REFUSED.store(true, Ordering::Relaxed),
            served => return served,
        }
    }
    serve(&cwd, false)
}

/// Runs `gentle-shell tower --no-open` (with `--json` when `json`) until it
/// prints its URL. Where the folder's agents run in a backend, the server
/// runs there, tied to the same input inside it (stopping the local
/// `wsl.exe` or `docker` wouldn't stop it); its page is reached through
/// the backend's forwarded localhost.
fn serve(cwd: &Path, json: bool) -> Result<(Server, String), String> {
    let args: &[&str] = if json {
        &["tower", "--no-open", "--json"]
    } else {
        &["tower", "--no-open"]
    };
    let in_backend: Vec<&str> = ["sh", "-c", TIED, "sh", "gentle-shell"]
        .into_iter()
        .chain(args.iter().copied())
        .collect();
    let mut command = match crate::features::backend::in_folder(cwd, &in_backend) {
        Some(command) => command,
        None => {
            let spec = pi_rpc::resolve_backend(cwd).map_err(|e| format!("{e:#}"))?;
            tied_to_stdin(spec.launcher_command(args.iter().copied()))
        }
    };
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Couldn't start gentle-shell tower: {e}"))?;
    let stdin = child.stdin.take();
    let mut stdout = BufReader::new(child.stdout.take().ok_or("no output")?);
    let mut stderr = child.stderr.take().ok_or("no error output")?;
    let mut line = String::new();
    while matches!(stdout.read_line(&mut line), Ok(n) if n > 0) {
        if let Some(url) = ready_url(&line) {
            drain(stdout);
            drain(stderr);
            return Ok((Server { child, stdin }, url));
        }
        line.clear();
    }
    // It ended without serving: say why, from its error output.
    let mut why = String::new();
    let _ = stderr.read_to_string(&mut why);
    drop(stdin);
    let _ = child.wait();
    Err(match why.trim() {
        "" => "gentle-shell tower ended without serving. Is your Gentle Shell up to date?".into(),
        why => why.to_string(),
    })
}

pub struct TowerView {
    cwd: PathBuf,
    state: State,
    server: Option<Server>,
    /// Its tab is the one on screen.
    shown: bool,
    /// A screen, dialog or popover of the window is over it.
    covered: bool,
    /// Where a tooltip of the window's chrome (a rail's) is drawn over the
    /// page, in the page's coordinates: the page is cut open there.
    hole: Option<Hole>,
    /// Where GPUI last drew the page, in window coordinates. The pane is a
    /// cached view, so a frame that reuses it keeps these bounds.
    page: Rc<Cell<Option<Bounds<Pixels>>>>,
    focus: FocusHandle,
    _start: Task<()>,
    _quit: Subscription,
}

impl Focusable for TowerView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl TowerView {
    pub fn new(cwd: PathBuf, cx: &mut Context<Self>) -> Self {
        let quit = cx.on_app_quit(|this, _| {
            this.server.take();
            async {}
        });
        let mut this = Self {
            cwd,
            state: State::Starting,
            server: None,
            // The workspace shows it once its tab is on screen.
            shown: false,
            covered: false,
            hole: None,
            page: Rc::default(),
            focus: cx.focus_handle(),
            _start: Task::ready(()),
            _quit: quit,
        };
        this.start(cx);
        this
    }

    /// A tab already serving `url`, with no server behind it (tests).
    #[cfg(test)]
    pub(crate) fn serving(url: String, cx: &mut Context<Self>) -> Self {
        Self {
            cwd: std::env::temp_dir(),
            state: State::Ready(cx.new(|_| WebSurface::new(url, None))),
            server: None,
            shown: false,
            covered: false,
            hole: None,
            page: Rc::default(),
            focus: cx.focus_handle(),
            _start: Task::ready(()),
            _quit: cx.on_app_quit(|_, _| async {}),
        }
    }

    #[cfg(test)]
    pub(crate) fn surface(&self) -> Option<&Entity<WebSurface>> {
        match &self.state {
            State::Ready(surface) => Some(surface),
            _ => None,
        }
    }

    /// Where the page was last drawn.
    #[cfg(test)]
    pub(crate) fn page_bounds(&self) -> Option<Bounds<Pixels>> {
        self.page.get()
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        self.state = State::Starting;
        self.server = None;
        let cwd = self.cwd.clone();
        self._start = cx.spawn(async move |this, cx| {
            let started = cx
                .background_executor()
                .spawn(async move { start(cwd) })
                .await;
            let _ = this.update(cx, |this, cx| {
                match started {
                    Ok((server, url)) => {
                        this.server = Some(server);
                        let (shown, covered, hole) = (this.shown, this.covered, this.hole);
                        let surface = cx.new(|cx| {
                            let mut surface = WebSurface::new(url, None);
                            surface.set_covered(covered, cx);
                            surface.set_hole(hole, cx);
                            if !shown {
                                surface.hide(cx);
                            }
                            surface
                        });
                        this.state = State::Ready(surface);
                    }
                    Err(why) => this.state = State::Failed(why),
                }
                cx.notify();
            });
        });
        cx.notify();
    }

    /// Builds the missing web app (`setup::tower`), then starts again.
    fn build(&mut self, cx: &mut Context<Self>) {
        self.state = State::Building(language::text(cx, "tower.build.status"));
        let words = Words::read(cx);
        let (tx, rx) = async_channel::unbounded::<String>();
        self._start = cx.spawn(async move |this, cx| {
            let done = cx.background_executor().spawn(async move {
                crate::features::setup::tower::install(
                    &move |line: String| {
                        let _ = tx.send_blocking(line);
                    },
                    &words,
                )
            });
            while let Ok(line) = rx.recv().await {
                let alive = this.update(cx, |this, cx| {
                    this.state = State::Building(line);
                    cx.notify();
                });
                if alive.is_err() {
                    return;
                }
            }
            let result = done.await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(()) => this.start(cx),
                Err(why) => {
                    this.state = State::Failed(why);
                    cx.notify();
                }
            });
        });
        cx.notify();
    }

    pub fn title(&self) -> SharedString {
        "Tower".into()
    }

    /// The web view floats over everything GPUI draws: a hidden tab drops it
    /// (and the page), anything over it only conceals it, so the page keeps
    /// its place. Called every frame; only changes reach the page.
    pub fn set_shown(&mut self, shown: bool, covered: bool, cx: &mut Context<Self>) {
        if (shown, covered) == (self.shown, self.covered) {
            return;
        }
        let was_shown = self.shown;
        self.shown = shown;
        self.covered = covered;
        if let State::Ready(surface) = &self.state {
            surface.update(cx, |surface, cx| {
                surface.set_covered(covered, cx);
                match (was_shown, shown) {
                    (false, true) => surface.show(cx),
                    (true, false) => surface.hide(cx),
                    _ => {}
                }
            });
        }
    }

    /// The window's chrome drew `tooltip` this frame (or none): where it
    /// overlaps the page, the page is cut open so the tooltip, which it would
    /// otherwise cover, shows through (see [`WebSurface::set_hole`]). Called
    /// every frame, after layout, and forwarded every time: the surface lets
    /// only changes reach the native view, and retries one that failed.
    pub fn set_tooltip(&mut self, tooltip: Option<ui::TooltipBounds>, cx: &mut Context<Self>) {
        let hole = tooltip
            .zip(self.page.get())
            .filter(|_| self.shown)
            .and_then(|(tip, page)| page_hole(tip.visible, tip.radius, page));
        self.hole = hole;
        if let State::Ready(surface) = &self.state {
            surface.update(cx, |surface, cx| surface.set_hole(hole, cx));
        }
    }
}

impl Render for TowerView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::shared::diagnostics::render("TowerView");
        let body = match &self.state {
            State::Ready(surface) => {
                let page = self.page.clone();
                return div()
                    .track_focus(&self.focus)
                    .size_full()
                    .relative()
                    .child(surface.clone())
                    .child(
                        canvas(move |bounds, _, _| page.set(Some(bounds)), |_, _, _, _| {})
                            .absolute()
                            .inset_0(),
                    )
                    .into_any_element();
            }
            State::Starting => v_flex()
                .gap_3()
                .items_center()
                .child(ui::spinner(gpui_kit::component::Size::Medium, ui::muted()))
                .child(
                    div()
                        .text_sm()
                        .text_color(ui::muted())
                        .child(language::text(cx, "tower.starting")),
                ),
            State::Building(line) => v_flex()
                .gap_3()
                .items_center()
                .w_full()
                .max_w(rems(36.))
                .child(ui::spinner(gpui_kit::component::Size::Medium, ui::muted()))
                .child(
                    div()
                        .text_sm()
                        .text_color(ui::fg())
                        .child(language::text(cx, "tower.building")),
                )
                .child(
                    div()
                        .text_size(ui::code_rems(12.))
                        .font_family(ui::mono())
                        .text_color(ui::muted())
                        .child(line.clone()),
                ),
            State::Failed(why) => {
                // Gentle Shell 4.9.0 shipped without Tower's web app.
                let missing_web = why.contains("web app is not built");
                v_flex()
                    .gap_3()
                    .items_center()
                    .w_full()
                    .max_w(rems(36.))
                    .child(div().text_sm().text_color(ui::fg()).child(if missing_web {
                        language::text(cx, "tower.failed.missing_web")
                    } else {
                        language::text(cx, "tower.failed.title")
                    }))
                    .child(
                        div()
                            .text_xs()
                            .text_color(ui::muted())
                            .when(missing_web, |d| {
                                d.child(language::text(cx, "tower.failed.missing_web_note"))
                            })
                            .when(!missing_web, |d| {
                                d.font_family(ui::mono())
                                    .text_size(ui::code_rems(12.))
                                    .child(why.clone())
                            }),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .when(missing_web, |d| {
                                d.child(
                                    ActionButton::new("tower-enable")
                                        .small()
                                        .primary()
                                        .label(language::text(cx, "tower.enable"))
                                        .on_click(cx.listener(|this, _, _, cx| this.build(cx))),
                                )
                            })
                            .child(
                                ActionButton::new("tower-retry")
                                    .small()
                                    .outline()
                                    .label(language::text(cx, "tower.retry"))
                                    .on_click(cx.listener(|this, _, _, cx| this.start(cx))),
                            ),
                    )
            }
        };
        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .p_6()
            .child(body)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::TowerView;
    use gpui_kit::{AppContext as _, Bounds, TestAppContext, point, px, size};

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<gpui_kit::Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }

    /// A tooltip whose box is at `x, y, w, h`, corners of 6 px.
    fn tip(x: f32, y: f32, w: f32, h: f32) -> Option<crate::shared::ui::TooltipBounds> {
        Some(crate::shared::ui::TooltipBounds {
            drawn: rect(x - 12., y - 12., w + 24., h + 24.),
            visible: rect(x, y, w, h),
            radius: px(6.),
        })
    }

    /// A tooltip of the window's chrome cuts a hole in the page where it is
    /// drawn over it, on the tab on screen; the page itself stays shown, and
    /// the hole closes once the tooltip is gone.
    #[gpui::test]
    fn a_chrome_tooltip_cuts_the_page_open_only_where_it_overlaps(cx: &mut TestAppContext) {
        let tower = cx.new(|cx| TowerView::serving("http://127.0.0.1:1/".into(), cx));
        cx.update(|cx| {
            tower.update(cx, |tower, cx| {
                tower.page.set(Some(rect(0., 40., 800., 500.)));
                tower.set_shown(true, false, cx);
                let page = |tower: &TowerView, cx: &gpui_kit::App| {
                    let surface = tower.surface().unwrap().read(cx);
                    (surface.is_covered(), surface.hole())
                };
                tower.set_tooltip(tip(760., 60., 80., 22.), cx);
                assert_eq!(
                    page(tower, cx),
                    (
                        false,
                        Some(crate::features::browser::Hole {
                            bounds: rect(760., 20., 80., 22.),
                            radius: px(6.),
                        })
                    ),
                    "a tooltip over the page cuts it open there and leaves it shown"
                );
                tower.set_tooltip(tip(810., 60., 80., 22.), cx);
                assert_eq!(
                    page(tower, cx),
                    (false, None),
                    "a tooltip clear of the page"
                );
                tower.set_tooltip(tip(760., 60., 80., 22.), cx);
                tower.set_tooltip(None, cx);
                assert_eq!(
                    page(tower, cx),
                    (false, None),
                    "a dismissed tooltip closes it"
                );

                tower.set_shown(true, true, cx);
                tower.set_tooltip(tip(760., 60., 80., 22.), cx);
                tower.set_tooltip(None, cx);
                assert!(page(tower, cx).0, "a screen over the page still covers it");
                tower.set_shown(true, false, cx);
                assert_eq!(page(tower, cx), (false, None));

                tower.set_shown(false, false, cx);
                tower.set_tooltip(tip(760., 60., 80., 22.), cx);
                assert_eq!(page(tower, cx).1, None, "a hidden tab ignores tooltips");
            });
        });
    }

    /// A close the native view refused is asked for again by the next frame's
    /// tooltip report, so the page doesn't stay hidden once it would work.
    #[gpui::test]
    fn a_refused_close_is_retried_by_the_next_frame(cx: &mut TestAppContext) {
        let tower = cx.new(|cx| TowerView::serving("http://127.0.0.1:1/".into(), cx));
        cx.update(|cx| {
            let surface = tower.read(cx).surface().unwrap().clone();
            surface.update(cx, |s, _| s.placements = Some(std::rc::Rc::default()));
            let tries = |cx: &gpui_kit::App| surface.read(cx).holes.0;
            tower.update(cx, |tower, cx| {
                tower.page.set(Some(rect(0., 40., 800., 500.)));
                tower.set_shown(true, false, cx);
                tower.set_tooltip(tip(760., 60., 80., 22.), cx);
            });
            surface.update(cx, |s, _| s.holes.1 = true);
            tower.update(cx, |tower, cx| tower.set_tooltip(None, cx));
            let failed = tries(cx);
            surface.update(cx, |s, _| s.holes.1 = false);
            tower.update(cx, |tower, cx| tower.set_tooltip(None, cx));
            assert_eq!(tries(cx), failed + 1, "the close is tried again");
            tower.update(cx, |tower, cx| tower.set_tooltip(None, cx));
            assert_eq!(tries(cx), failed + 1, "and then left alone");
        });
    }
}
