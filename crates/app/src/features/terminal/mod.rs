//! A real terminal pane: the user's login shell in a PTY (rio-vt's
//! `teletypewriter` + `Machine` + `Crosswords`) or a relay-owned shell,
//! painted cell-accurately with GPUI.

mod apc;
mod boxdrawing;
mod card;
mod colors;
mod images;
mod keys;
mod paste;

pub(crate) use keys::{CONTEXT as KEY_CONTEXT, SendKeystroke, shortcut_catalog};

use card::{Hovered, PastedPaths, PathBounds, PathPaint, PathSpans, hovered_path, paint_card};
use images::{ImageLayer, ImagePaint, ImageStore, convert, image_paints, paint_images};
use paste::{
    ClipboardPaste, MAX_PASTED_IMAGES, PastedImage, SavedImages, TempImages, clipboard_paste,
    paste_sends_ctrl_v, pasted_paths_text, save_images,
};

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use gentle_core::box_drawing::{self, Corner, Piece};
use gentle_core::double_interrupt::{self, DoubleInterrupt, Outcome};
use gentle_core::paths::ShellKind;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::{WindowExt as _, notification::Notification};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rio_vt::ansi::CursorShape;
use rio_vt::ansi::graphics::{KITTY_PLACEHOLDER, OverlayViewport};
use rio_vt::config::colors::{AnsiColor, NamedColor};
use rio_vt::corcovado::channel::{SendError, Sender as MachineSender};
use rio_vt::crosswords::grid::Scroll;
use rio_vt::crosswords::pos::{Column, Line, Pos, Side};
use rio_vt::crosswords::square::{Square, Wide};
use rio_vt::crosswords::style::StyleFlags;
use rio_vt::crosswords::{Crosswords, CrosswordsSize, Mode};
use rio_vt::event::sync::FairMutex;
use rio_vt::event::{EventListener, Msg, RioEvent, TerminalDamage, WindowId, WindowSize};
use rio_vt::performer::Machine;
use rio_vt::performer::handler::Processor;
use rio_vt::selection::{Selection, SelectionType};
use rio_vt::teletypewriter;

use crate::features::files::FileDrag;
use crate::features::remote::{self, RelayTerminal, TerminalRecord};
use crate::platform::shell_idle::ShellIdle;
use crate::shared::language;
use crate::shared::ui;

/// Lines of scrollback the pane keeps: alacritty's default, which the pane
/// always had.
const SCROLLBACK_LINES: usize = 10_000;

/// The pane's default cursor shape: a thin line, as the user asked for over
/// the engine's (and alacritty's) block. A program can still ask for another.
const DEFAULT_CURSOR: CursorShape = CursorShape::Beam;

/// Font size and padding in px at 100 %; they follow the interface size.
const FONT_SIZE: f32 = 13.;
const LINE_HEIGHT: f32 = 1.3;
const PADDING: f32 = 10.;

pub(crate) const INITIAL_GRID: (u16, u16) = (24, 80);

/// The terminal's font size: its own chosen size at the interface zoom,
/// independent of the interface font size (which sets the rem).
fn font_size(window: &Window) -> Pixels {
    ui::terminal_px(FONT_SIZE, window.rem_size())
}

/// Events a terminal pane reports to its host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalEvent {
    /// The OSC title changed (or was reset); re-read [`TerminalView::title`].
    TitleChanged,
    /// The shell process exited; the workspace closes the pane.
    Exited,
    /// Ctrl+C twice at an idle prompt: close the pane like ⌘W would.
    CloseRequested,
    /// This computer's shell wrote ([`TerminalView::shell_cwd`] may have
    /// changed: a `cd` prints its prompt), at most once every
    /// [`SHELL_WROTE_EVERY`]; a write within it is told when it is up.
    ShellWrote,
}

/// Forwards PTY/terminal events from the I/O thread to the view.
#[derive(Clone)]
struct Listener {
    events: async_channel::Sender<RioEvent>,
    relay: bool,
}

impl EventListener for Listener {
    fn send_event(&self, event: RioEvent, _: WindowId) {
        // OSC 52 from a relay is untrusted. Human copy and paste bypass
        // these emulator events and still use the host clipboard.
        if !self.relay
            || !matches!(
                event,
                RioEvent::ClipboardStore(..) | RioEvent::ClipboardLoad(..)
            )
        {
            let _ = self.events.try_send(event);
        }
    }
}

/// Where the grid was last painted; shared with the paint closure so mouse
/// events can map pixels to cells.
struct Geometry {
    origin: Point<Pixels>,
    cell: Size<Pixels>,
    columns: usize,
    lines: usize,
    /// The terminal's modes when it was painted, so a mouse move reads
    /// whether its program wants motion without taking the terminal's lock.
    mode: Mode,
    /// The scrollback the last paint showed (the display offset), so a
    /// mouse move maps its viewport cell to the program's screen cell.
    offset: usize,
    /// The program's screen cell whose motion it last heard, so a move
    /// within it isn't reported twice. Cleared when mouse reporting turns
    /// off or on — the program of the new mode hasn't heard any cell — so
    /// the first motion after either is reported.
    last_mouse_cell: Option<(usize, usize)>,
    /// The grid the engine was last sized to, its cells' pixels included:
    /// it is told again only when this changes.
    engine_size: Option<(usize, usize, u16, u16)>,
}

impl Geometry {
    /// One cell in whole pixels: what the PTY's window size always reported.
    fn cell_px(&self) -> (u16, u16) {
        (
            f32::from(self.cell.width) as u16,
            f32::from(self.cell.height) as u16,
        )
    }

    /// The grid for the engine, which sizes images with the cell's pixels.
    fn size(&self) -> CrosswordsSize {
        let (width, height) = self.cell_px();
        CrosswordsSize::new_with_dimensions(
            self.columns,
            self.lines,
            u32::from(width) * self.columns as u32,
            u32::from(height) * self.lines as u32,
            u32::from(width),
            u32::from(height),
        )
    }

    fn window_size(&self) -> WindowSize {
        let (width, height) = self.cell_px();
        WindowSize {
            rows: self.lines as u16,
            cols: self.columns as u16,
            width: width * self.columns as u16,
            height: height * self.lines as u16,
        }
    }

    /// Sizes `term` for the grid last measured, cells' pixels included (a
    /// font or zoom change that keeps the counts still moves the images
    /// the engine places by cells), and says whether its counts of columns
    /// or lines changed, which is what the PTY is told.
    fn sync(&mut self, columns: usize, lines: usize, term: &mut Crosswords<Listener>) -> bool {
        let resized = self.columns != columns || self.lines != lines;
        if resized {
            self.columns = columns;
            self.lines = lines;
        }
        let (width, height) = self.cell_px();
        let size = (self.columns, self.lines, width, height);
        if self.engine_size != Some(size) {
            self.engine_size = Some(size);
            term.resize(self.size());
        }
        resized
    }

    /// Viewport cell under `position`, clamped to the grid, and the cell half.
    fn cell_at(&self, position: Point<Pixels>) -> (usize, usize, Side) {
        let cw = f32::from(self.cell.width).max(1.);
        let ch = f32::from(self.cell.height).max(1.);
        let x = f32::from(position.x - self.origin.x).max(0.);
        let y = f32::from(position.y - self.origin.y).max(0.);
        let col = ((x / cw) as usize).min(self.columns.saturating_sub(1));
        let row = ((y / ch) as usize).min(self.lines.saturating_sub(1));
        let side = if x - col as f32 * cw > cw / 2. {
            Side::Right
        } else {
            Side::Left
        };
        (row, col, side)
    }
}

/// The program and arguments a PTY of this computer runs when no backend
/// runs its shell: [`login_shell`], or a test's shell.
type LocalShell = fn() -> (String, Vec<String>);

// Tests: how many times this thread read a shell's folder from the system.
#[cfg(test)]
thread_local! {
    pub(crate) static SHELL_CWD_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

enum Launch {
    Pty(PathBuf, Option<Vec<String>>, LocalShell),
    Relay(RemoteShell),
}

/// At most how often a shell of this computer that keeps writing tells
/// its pane so ([`TerminalEvent::ShellWrote`]).
const SHELL_WROTE_EVERY: std::time::Duration = std::time::Duration::from_secs(1);

struct RemoteShell {
    machine: String,
    id: String,
    title: SharedString,
    connection: Option<Rc<RelayTerminal>>,
    ending_detached: bool,
}

pub struct TerminalView {
    term: Arc<FairMutex<Crosswords<Listener>>>,
    pty: Option<MachineSender<Msg>>,
    relay: Option<RemoteShell>,
    error: Option<SharedString>,
    focus_handle: FocusHandle,
    cwd: Option<PathBuf>,
    /// The process of this computer's login shell (on Linux and macOS),
    /// whose folder [`Self::shell_cwd`] reads; `None` for a backend's or
    /// another machine's shell, a PTY that didn't start, and on Windows.
    shell: Option<u32>,
    /// Its folder as last read ([`Self::shell_cwd`]).
    shell_folder: Option<PathBuf>,
    _focused: Subscription,
    /// When [`TerminalEvent::ShellWrote`] was last told, and whether a
    /// write waits to be told once [`SHELL_WROTE_EVERY`] is up.
    shell_told: Option<Instant>,
    shell_due: bool,
    osc_title: Option<String>,
    exited: bool,
    geometry: Rc<RefCell<Geometry>>,
    images: Rc<RefCell<ImageStore>>,
    /// The images pasted in this pane, for the card while the pointer rests
    /// on one of their paths.
    pasted: Rc<RefCell<Vec<PastedImage>>>,
    /// The PNGs a paste wrote to the temp folder: they go with the pane.
    temp_images: TempImages,
    /// The pasted image whose path the pointer is on, if any, and the
    /// rectangle it is on: for its card.
    hovered: Rc<RefCell<Option<Hovered>>>,
    /// Where the last frame painted each pasted path, for the pointer.
    path_bounds: Rc<RefCell<PathBounds>>,
    /// The pasted paths the last frame found in the rows: looked for again
    /// only when the rows or the pasted images change.
    spans: Rc<RefCell<PathSpans>>,
    /// Where the pointer is, while it is over the pane: the hover follows
    /// a path that moves under it.
    pointer: Rc<Cell<Option<Point<Pixels>>>>,
    /// The cell measured for a font size and family; measured again when the
    /// interface size or the terminal font changes.
    cell: Option<(Pixels, SharedString, CellMetrics)>,
    selecting: bool,
    reported_buttons: gentle_core::terminal_mouse::ReportedButtons,
    /// Whether the window's pointer leave ends what the program holds:
    /// native Wayland delivers a button's release only to the surface the
    /// pointer is on, and takes that focus with the leave — an overview
    /// or a workspace switch grabbing the pointer mid-drag leaves no
    /// release to hear — while X11 reports the leave a held drag crosses
    /// at the window's edge and its implicit grab keeps the drag's
    /// events — the release included — coming, macOS keeps a drag's
    /// moves and release coming after the leave, and Windows never
    /// reports one at all.
    leave_releases_held: bool,
    scroll_accum: f32,
    /// Dead-key / IME composition in progress.
    marked: Option<String>,
    /// Tells whether the shell is idle at its prompt; `None` when it can't
    /// be told (a backend's shell, a PTY that didn't start), and then a
    /// double Ctrl+C never closes the pane.
    shell_idle: Option<ShellIdle>,
    /// A first Ctrl+C at an idle prompt, waiting for the second.
    double_interrupt: DoubleInterrupt,
    /// Counts the close hints shown, so each one runs its own fade.
    close_hints: u64,
    /// The shell's output repaints at most ~30 times a second.
    stream_pace: ui::StreamPace,
    /// The syntax the shell reads, so a dropped or pasted path is quoted
    /// for it: a POSIX shell's everywhere but this Windows computer's own
    /// shell (cmd or PowerShell). A backend's (`wsl.exe`, `ssh`) and another
    /// machine's are Linux or macOS shells.
    shell_kind: ShellKind,
    /// The shell runs on this computer (the floating one), so a dropped
    /// path is typed as this computer writes it; a pane's shell runs where
    /// the workspace's agents do and reads it as that backend spells it.
    local_shell: bool,
}

impl EventEmitter<TerminalEvent> for TerminalView {}

impl Focusable for TerminalView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Drop for TerminalView {
    fn drop(&mut self) {
        if let Some(pty) = &self.pty {
            let _ = pty.send(Msg::Shutdown);
        }
    }
}

/// The local login shell: its program and arguments.
#[cfg(unix)]
fn login_shell() -> (String, Vec<String>) {
    let program = std::env::var("SHELL")
        .ok()
        .filter(|s| !s.is_empty() && Path::new(s).exists())
        .or_else(|| {
            Path::new("/bin/zsh")
                .exists()
                .then(|| "/bin/zsh".to_string())
        })
        .unwrap_or_else(|| "/bin/sh".to_string());
    (program, vec!["-l".to_string()])
}

/// The local login shell: its program and arguments.
#[cfg(windows)]
fn login_shell() -> (String, Vec<String>) {
    let program = std::env::var("COMSPEC")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "powershell.exe".to_string());
    (program, Vec::new())
}

/// The syntax the shell a `program` of this computer starts as reads.
fn local_shell_kind(program: &str) -> ShellKind {
    if cfg!(windows) {
        ShellKind::windows_program(program)
    } else {
        ShellKind::Posix
    }
}

/// macOS GUI launches (`launchd`) inherit no locale variables, leaving shells
/// like Zsh in the `C` locale where non-ASCII bytes render as `<ffffffff>`.
/// True when none of `LC_ALL`, `LC_CTYPE`, or `LANG` is set to a non-empty value.
#[cfg(target_os = "macos")]
fn needs_utf8_locale(
    lc_all: Option<&std::ffi::OsStr>,
    lc_ctype: Option<&std::ffi::OsStr>,
    lang: Option<&std::ffi::OsStr>,
) -> bool {
    [lc_all, lc_ctype, lang]
        .into_iter()
        .all(|value| value.is_none_or(std::ffi::OsStr::is_empty))
}

/// Starts the PTY and its I/O thread. Also a way to ask whether the shell is
/// idle, and its process (Linux and macOS), for the local login shell only:
/// a backend's shell (`wsl.exe`, `ssh`) runs its jobs, in its folders,
/// where this machine can't see them.
fn spawn_pty(
    cwd: &Path,
    term: Arc<FairMutex<Crosswords<Listener>>>,
    listener: Listener,
    size: WindowSize,
    backend: Option<Vec<String>>,
    local_shell: LocalShell,
) -> anyhow::Result<(MachineSender<Msg>, Option<ShellIdle>, Option<u32>)> {
    // Where the project's agents run, the backend's login shell in the
    // project folder; there the folder is the backend's, so the PTY starts
    // from the user's home here.
    let (program, args, working_directory, local) = match backend {
        Some(argv) => (
            argv[0].clone(),
            argv[1..].to_vec(),
            dirs::home_dir().unwrap_or_else(std::env::temp_dir),
            false,
        ),
        None => {
            let (program, args) = local_shell();
            // The PTY takes the folder as text: one that isn't UTF-8 (Linux)
            // would reach it mangled, and the shell wouldn't start.
            let working_directory = if cwd.is_dir() && cwd.to_str().is_some() {
                cwd.to_path_buf()
            } else {
                dirs::home_dir().unwrap_or_else(|| cwd.to_path_buf())
            };
            (program, args, working_directory, true)
        }
    };
    let mut env = HashMap::from([
        ("TERM".to_string(), "xterm-256color".to_string()),
        ("COLORTERM".to_string(), "truecolor".to_string()),
        ("TERM_PROGRAM".to_string(), "GentleShell".to_string()),
    ]);
    #[cfg(target_os = "macos")]
    if local
        && needs_utf8_locale(
            std::env::var_os("LC_ALL").as_deref(),
            std::env::var_os("LC_CTYPE").as_deref(),
            std::env::var_os("LANG").as_deref(),
        )
    {
        env.insert("LC_CTYPE".to_string(), "UTF-8".to_string());
    }
    if local && let Some(bin) = crate::platform::shims::terminal_bin() {
        let inherited = std::env::var_os("PATH");
        let entries = inherited.iter().flat_map(std::env::split_paths);
        if let Ok(path) = std::env::join_paths(entries.chain([bin]))
            && let Ok(path) = path.into_string()
        {
            env.insert("PATH".into(), path);
        }
    }
    // A backend's argv carries paths with spaces: quote each argument, as
    // the PTY's command line is one string on Windows.
    #[cfg(windows)]
    let args = windows_argv(&args);
    let working_directory = Some(working_directory.display().to_string());
    let env = Some(env.into_iter().collect());
    // The Windows PTY takes no pixel size.
    #[cfg(unix)]
    let mut pty = teletypewriter::create_pty_with_spawn(
        Some(&program),
        args,
        &working_directory,
        env,
        size.cols,
        size.rows,
        size.width,
        size.height,
    )?;
    #[cfg(windows)]
    let mut pty = teletypewriter::create_pty(
        Some(&program),
        args,
        &working_directory,
        env,
        size.cols,
        size.rows,
    )?;
    // The process the PTY keeps for a shell of this computer, whose
    // folder is read ([`TerminalView::shell_cwd`]); `None` for a
    // backend's shell, and on Windows.
    #[cfg(unix)]
    let shell = if local {
        u32::try_from(*pty.child.pid).ok()
    } else {
        None
    };
    #[cfg(not(unix))]
    let shell = None;
    let shell_idle = if local {
        ShellIdle::new(&mut pty, &program)
    } else {
        None
    };
    let machine = Machine::new(
        term,
        apc::FilteredPty::new(pty),
        listener,
        WindowId::from(0),
        0,
    )
    .map_err(|err| anyhow::anyhow!("{err}"))?;
    let sender = machine.channel();
    machine.spawn();
    Ok((sender, shell_idle, shell))
}

/// The two characters a Windows command line treats specially.
#[cfg(any(windows, test))]
const BACKSLASH: char = '\u{5c}';
#[cfg(any(windows, test))]
const TAB: char = '\u{9}';

/// Each argument quoted the way the C runtime reads a Windows command line
/// (after the Rust standard library's own argument escaping).
#[cfg(any(windows, test))]
fn windows_argv(args: &[String]) -> Vec<String> {
    args.iter()
        .map(|arg| {
            let quote = arg.is_empty() || arg.contains([' ', TAB]);
            let mut quoted = String::with_capacity(arg.len() + 2);
            if quote {
                quoted.push('"');
            }
            let mut backslashes = 0;
            for c in arg.chars() {
                if c == BACKSLASH {
                    backslashes += 1;
                } else {
                    if c == '"' {
                        // n backslashes before a quote make 2n + 1 of them.
                        quoted.extend(std::iter::repeat_n(BACKSLASH, backslashes + 1));
                    }
                    backslashes = 0;
                }
                quoted.push(c);
            }
            if quote {
                // n trailing backslashes make 2n of them, before the quote.
                quoted.extend(std::iter::repeat_n(BACKSLASH, backslashes));
                quoted.push('"');
            }
            quoted
        })
        .collect()
}

impl TerminalView {
    /// The modes the program inside asked for: the alternate screen says a
    /// full-screen program runs, bracketed paste that it takes pastes itself.
    fn modes(&self) -> Mode {
        self.term.lock().mode()
    }
}

fn mono_font() -> Font {
    font(ui::terminal_mono())
}

/// Registers the terminal's key bindings from the app's defaults (like every
/// other feature's `bind_keys`), so a keymap reload rebinds them instead of
/// the first terminal installing them once.
pub(crate) fn bind_keys(cx: &mut App) {
    keys::bind_keys(cx);
}

/// Starts background maintenance for terminal panes (sweeping leftover
/// pasted-image PNGs from crashed launches without blocking startup).
pub(crate) fn init(cx: &mut App) {
    cx.background_executor()
        .spawn(async { paste::sweep_stale_temp_images() })
        .detach();
}

/// Gives the engine a relayed shell's `bytes`, and says whether the
/// frame may then be presented: not while a synchronized update (mode
/// 2026) holds it. The PTY path's I/O loop parses the output as it comes
/// and only tells of the damage once the hold is over; the update's end is
/// output too, so the bytes can't wait for it.
fn relay_output(
    term: &mut Crosswords<Listener>,
    parser: &mut Processor,
    filter: &mut apc::ApcFilter,
    bytes: &[u8],
) -> bool {
    parser.advance(term, &filter.feed(bytes));
    !term.synchronized_output()
}

impl TerminalView {
    pub fn new(cwd: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let backend = crate::features::backend::terminal(&cwd);
        Self::build(Launch::Pty(cwd, backend, login_shell), window, cx)
    }

    /// The floating shell runs on this computer, independently of where
    /// the workspace runs its agents and terminal panes.
    pub fn new_local(cwd: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::build(Launch::Pty(cwd, None, login_shell), window, cx)
    }

    /// A shell of this computer in `cwd` that runs `shell` instead of the
    /// user's login shell.
    #[cfg(all(test, unix))]
    pub(crate) fn with_shell(
        cwd: PathBuf,
        shell: LocalShell,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(Launch::Pty(cwd, None, shell), window, cx)
    }

    pub(crate) fn new_remote(
        machine: String,
        title: SharedString,
        connection: RelayTerminal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(
            Launch::Relay(RemoteShell {
                machine,
                id: connection.id().to_owned(),
                title,
                connection: Some(Rc::new(connection)),
                ending_detached: false,
            }),
            window,
            cx,
        )
    }

    fn build(launch: Launch, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (tx, rx) = async_channel::unbounded::<RioEvent>();
        let listener = Listener {
            events: tx,
            relay: matches!(launch, Launch::Relay(_)),
        };
        let font_size = font_size(window);
        let metrics = Self::measure_cell(font_size, window);
        let geometry = Geometry {
            origin: Point::default(),
            cell: metrics.size,
            columns: 80,
            lines: 24,
            mode: Mode::empty(),
            offset: 0,
            last_mouse_cell: None,
            engine_size: None,
        };
        let shell_kind = match &launch {
            // A backend's (`wsl.exe`, `ssh`) and another machine's are Linux or macOS shells.
            Launch::Pty(_, Some(_), _) | Launch::Relay(_) => ShellKind::Posix,
            Launch::Pty(_, None, local_shell) => local_shell_kind(&local_shell().0),
        };
        let term = Arc::new(FairMutex::new(Crosswords::new(
            geometry.size(),
            DEFAULT_CURSOR,
            listener.clone(),
            WindowId::from(0),
            0,
            SCROLLBACK_LINES,
        )));
        // One cell per code point, as the pane always laid text out; the
        // engine clusters graphemes until told otherwise.
        term.lock().set_grapheme_clustering(false);
        // A shell of this computer (the login shell, no backend) gets paths
        // typed into it; a backend's or another machine's doesn't.
        let local_shell = matches!(&launch, Launch::Pty(_, None, _));
        let (cwd, relay, pty, shell_idle, error, shell) = match launch {
            Launch::Pty(cwd, backend, local_shell_fn) => match spawn_pty(
                &cwd,
                term.clone(),
                listener,
                geometry.window_size(),
                backend,
                local_shell_fn,
            ) {
                Ok((sender, shell_idle, shell)) => {
                    (Some(cwd), None, Some(sender), shell_idle, None, shell)
                }
                Err(err) => (
                    Some(cwd),
                    None,
                    None,
                    None,
                    Some(SharedString::from(format!(
                        "{} {err}",
                        language::text(cx, "terminal.error.start.prefix")
                    ))),
                    None,
                ),
            },
            Launch::Relay(relay) => {
                Self::read_relay(relay.connection.as_ref().unwrap().incoming(), cx);
                (None, Some(relay), None, None, None, None)
            }
        };

        cx.spawn(async move |this, cx| {
            while let Ok(event) = rx.recv().await {
                let mut batch = vec![event];
                while let Ok(event) = rx.try_recv() {
                    batch.push(event);
                }
                let alive = this.update(cx, |this, cx| {
                    // Output alone repaints at the stream's pace; anything
                    // else (an exit, a title) at once.
                    let output = batch
                        .iter()
                        .all(|e| matches!(e, RioEvent::TerminalDamaged(_)));
                    for event in batch {
                        this.on_term_event(event, cx);
                    }
                    if output {
                        ui::repaint_stream(this, |this| &mut this.stream_pace, cx);
                    } else {
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();

        let focus_handle = cx.focus_handle();
        Self {
            term,
            pty,
            relay,
            error,
            _focused: cx.on_focus(&focus_handle, window, |this, _, cx| this.on_focused(cx)),
            focus_handle,
            cwd,
            shell,
            shell_folder: None,
            shell_told: None,
            shell_due: false,
            osc_title: None,
            exited: false,
            geometry: Rc::new(RefCell::new(geometry)),
            images: Rc::new(RefCell::new(ImageStore::default())),
            pasted: Rc::new(RefCell::new(Vec::new())),
            temp_images: TempImages::default(),
            hovered: Rc::new(RefCell::new(None)),
            path_bounds: Rc::new(RefCell::new(Vec::new())),
            spans: Rc::new(RefCell::new(PathSpans::default())),
            pointer: Rc::new(Cell::new(None)),
            cell: Some((font_size, ui::terminal_mono(), metrics)),
            selecting: false,
            // GPUI renames Left and Right into each other only on macOS
            // (a Ctrl+click); only there may a release under a name the
            // pane never saw let go of the gesture it ends.
            reported_buttons: gentle_core::terminal_mouse::ReportedButtons::new(cfg!(
                target_os = "macos"
            )),
            // The window's leave ends what the program holds only on
            // native Wayland, where no release follows it; X11's grab
            // keeps a held drag's release coming to the window itself.
            leave_releases_held: crate::platform::display::window()
                == gentle_core::display_server::DisplayServer::Wayland,
            scroll_accum: 0.,
            marked: None,
            shell_idle,
            double_interrupt: DoubleInterrupt::default(),
            close_hints: 0,
            stream_pace: Default::default(),
            shell_kind,
            local_shell,
        }
    }

    fn read_relay(incoming: async_channel::Receiver<serde_json::Value>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            // Escape sequences (including UTF-8) can span output records.
            let mut parser = Processor::default();
            let mut filter = apc::ApcFilter::new();
            loop {
                // A synchronized update (mode 2026) holds the frame until
                // the terminal's deadline: wait for it, or for the next
                // record, whichever comes first.
                let deadline = this
                    .update(cx, |this, _| this.term.lock().sync_update_deadline())
                    .ok()
                    .flatten();
                let received = if let Some(deadline) = deadline {
                    let timer = cx
                        .background_executor()
                        .timer(deadline.saturating_duration_since(Instant::now()));
                    smol::future::or(async { Some(incoming.recv().await) }, async {
                        timer.await;
                        None
                    })
                    .await
                } else {
                    Some(incoming.recv().await)
                };
                let alive = this.update(cx, |this, cx| {
                    let Some(relay) = &mut this.relay else {
                        return false;
                    };
                    let Some(connection) = &relay.connection else {
                        return false;
                    };
                    let was_closing = connection.closing();
                    let record = match received {
                        None => {
                            this.term.lock().end_sync_update();
                            cx.notify();
                            return true;
                        }
                        Some(Ok(message)) => connection.record(&message),
                        Some(Err(_)) => {
                            // EOF only detaches. Keep the screen readable.
                            this.term.lock().end_sync_update();
                            relay.connection = None;
                            if was_closing {
                                remote::refresh_terminals(&relay.machine, cx);
                            }
                            cx.notify();
                            return false;
                        }
                    };
                    match record {
                        Ok(Some(TerminalRecord::Output(bytes))) => {
                            let presents = relay_output(
                                &mut this.term.lock(),
                                &mut parser,
                                &mut filter,
                                &bytes,
                            );
                            remote::shell_wrote(&relay.machine, cx);
                            if presents {
                                ui::repaint_stream(this, |this| &mut this.stream_pace, cx);
                            }
                            return true;
                        }
                        Ok(Some(TerminalRecord::Ended)) => {
                            relay.connection = None;
                            remote::terminal_ended(&relay.machine, &relay.id, cx);
                            this.shell_exited(cx);
                            cx.notify();
                            return false;
                        }
                        Ok(Some(TerminalRecord::Refused(why))) => {
                            if was_closing && !connection.closing() {
                                remote::refresh_terminals(&relay.machine, cx);
                            }
                            this.error = Some(why.into());
                        }
                        Err(error) => {
                            relay.connection = None;
                            if was_closing {
                                remote::refresh_terminals(&relay.machine, cx);
                            }
                            this.error = Some(error.to_string().into());
                            cx.notify();
                            return false;
                        }
                        Ok(None) => return true,
                    }
                    cx.notify();
                    true
                });
                if !matches!(alive, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    pub(crate) fn is_remote(&self) -> bool {
        self.relay.is_some()
    }

    pub(crate) fn relay_machine(&self) -> Option<&str> {
        self.relay.as_ref().map(|relay| relay.machine.as_str())
    }

    /// The machine (its key) and the relay's id of the shell this pane
    /// shows from another machine; `None` for a shell of this computer.
    pub(crate) fn relay_terminal(&self) -> Option<(&str, &str)> {
        self.relay
            .as_ref()
            .map(|relay| (relay.machine.as_str(), relay.id.as_str()))
    }

    /// Shell identity survives EOF so its pane and inventory still list once.
    pub(crate) fn follows_terminal(&self, machine: &str, id: &str) -> bool {
        !self.exited
            && self
                .relay
                .as_ref()
                .is_some_and(|relay| relay.machine == machine && relay.id == id)
    }

    pub(crate) fn can_reattach(&self) -> bool {
        !self.exited
            && self
                .relay
                .as_ref()
                .is_some_and(|relay| relay.connection.is_none() && !relay.ending_detached)
    }

    pub(crate) fn end_relay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(relay) = &mut self.relay else {
            return;
        };
        if self.exited || relay.ending_detached {
            return;
        }
        if let Some(connection) = &relay.connection {
            if connection.closing() {
                return;
            }
            self.error = connection.end().err().map(|error| {
                remote::refresh_terminals(&relay.machine, cx);
                error.to_string().into()
            });
        } else {
            // A shell that can't be ended (relay restarted, machine gone) never keeps its pane.
            let title = relay.title.clone();
            let abandon = move |this: &mut Self,
                                error: anyhow::Error,
                                window: &mut Window,
                                cx: &mut Context<Self>| {
                window.push_notification(Notification::warning(format!("{title}: {error}")), cx);
                this.shell_exited(cx);
            };
            match remote::close_detached_terminal(&relay.machine, &relay.id, cx) {
                Ok(close) => {
                    relay.ending_detached = true;
                    self.error = None;
                    cx.spawn_in(window, async move |this, cx| {
                        let result = close.await;
                        let _ = this.update_in(cx, |this, window, cx| {
                            if let Some(relay) = &mut this.relay {
                                relay.ending_detached = false;
                            }
                            match result {
                                Ok(()) => this.shell_exited(cx),
                                Err(error) => abandon(this, error, window, cx),
                            }
                            cx.notify();
                        });
                    })
                    .detach();
                }
                Err(error) => abandon(self, error, window, cx),
            }
        }
        cx.notify();
    }

    pub(crate) fn has_pty(&self) -> bool {
        self.pty.is_some()
    }

    /// The folder this computer's login shell worked in when last read
    /// (after it wrote, or when the pane gained focus: never on a draw);
    /// `None` when that can't be told ([`Self::shell`]), before the first
    /// read, or once it has exited.
    pub(crate) fn shell_cwd(&self) -> Option<PathBuf> {
        self.shell_folder.clone().filter(|_| !self.exited)
    }

    /// Read the shell's folder from its process ([`Self::shell_cwd`]);
    /// whether it changed.
    fn read_shell_cwd(&mut self) -> bool {
        let Some(pid) = self.shell.filter(|_| !self.exited) else {
            return false;
        };
        #[cfg(test)]
        SHELL_CWD_READS.with(|reads| reads.set(reads.get() + 1));
        let folder = pi_rpc::process_cwd(pid);
        let changed = folder.is_some() && folder != self.shell_folder;
        if changed {
            self.shell_folder = folder;
        }
        changed
    }

    /// The pane gained focus: this computer's shell's folder is read
    /// again (the docked panels redraw when it moved); another machine's
    /// shell has that machine asked again at its quickest
    /// ([`remote::shell_focused`]).
    fn on_focused(&mut self, cx: &mut Context<Self>) {
        if let Some(relay) = &self.relay {
            remote::shell_focused(&relay.machine, cx);
        } else if self.read_shell_cwd() {
            cx.notify();
        }
    }

    /// This computer's shell wrote: tell [`TerminalEvent::ShellWrote`] now,
    /// or, within [`SHELL_WROTE_EVERY`] of the last time, once it is up (on
    /// the app's clock), so its last `cd` is told; nothing while it writes
    /// nothing.
    fn tell_shell_wrote(&mut self, cx: &mut Context<Self>) {
        if self.shell.is_none() || self.shell_due {
            return;
        }
        let now = cx.background_executor().now();
        let wait = self.shell_told.map_or(std::time::Duration::ZERO, |told| {
            SHELL_WROTE_EVERY.saturating_sub(now.saturating_duration_since(told))
        });
        if wait.is_zero() {
            self.shell_told = Some(now);
            self.read_shell_cwd();
            cx.emit(TerminalEvent::ShellWrote);
            return;
        }
        self.shell_due = true;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |this, cx| {
                this.shell_due = false;
                this.tell_shell_wrote(cx);
            });
        })
        .detach();
    }

    /// Whether a command runs at the shell's prompt, which closing the
    /// terminal (or quitting) stops. A shell this machine can't follow (a
    /// backend's) counts as idle: nothing tells.
    pub fn running_command(&self) -> bool {
        !self.exited && self.shell_idle.as_ref().is_some_and(|shell| !shell.idle())
    }

    /// OSC title if the shell set one, otherwise `user@cwd-leaf`.
    pub fn title(&self) -> SharedString {
        if let Some(title) = self.osc_title.as_ref().filter(|t| !t.trim().is_empty()) {
            return title.clone().into();
        }
        if let Some(relay) = &self.relay {
            return relay.title.clone();
        }
        let cwd = self.cwd.as_deref().unwrap_or_else(|| Path::new(""));
        let user = std::env::var("USER")
            .or_else(|_| std::env::var("USERNAME"))
            .unwrap_or_default();
        let leaf = cwd
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| cwd.display().to_string());
        if user.is_empty() {
            leaf.into()
        } else {
            format!("{user}@{leaf}").into()
        }
    }

    fn measure_cell(font_size: Pixels, window: &mut Window) -> CellMetrics {
        let text_system = window.text_system();
        let font_id = text_system.resolve_font(&mono_font());
        let advance = |c: char| text_system.advance(font_id, font_size, c).ok();
        let width = advance('m').map(|s| s.width).unwrap_or(font_size * 0.6);
        let probes: Vec<Pixels> = MONOSPACE_PROBES
            .iter()
            .filter_map(|&c| advance(c).map(|s| s.width))
            .collect();
        CellMetrics {
            size: size(width, px((f32::from(font_size) * LINE_HEIGHT).round())),
            monospace: same_advance(width, &probes),
        }
    }

    fn cell_size(&mut self, window: &mut Window) -> CellMetrics {
        let font_size = font_size(window);
        let family = ui::terminal_mono();
        match &self.cell {
            Some((measured, measured_family, cell))
                if *measured == font_size && *measured_family == family =>
            {
                *cell
            }
            _ => {
                let cell = Self::measure_cell(font_size, window);
                self.cell = Some((font_size, family, cell));
                cell
            }
        }
    }

    /// Bytes out to the shell this pane runs: its PTY of this computer, or
    /// else the relay connection that owns it. Whether they were sent.
    fn send(&self, bytes: Cow<'static, [u8]>) -> bool {
        if let Some(pty) = &self.pty {
            // corcovado queues the message before waking the PTY machine's
            // poll (its `Sender::send` is the queue's push, then a
            // readiness toggle), and a toggle that fails still leaves
            // the bytes queued: the machine drains them on its next wake
            // — the PTY's own output, a child exit, or a synchronized-
            // update deadline — and until then later sends don't wake it
            // either, so they do reach the program, late. A press sent
            // that way counts as delivered, so the view holds it and
            // reports the release the program waits for; treating it as
            // undelivered would start a local selection over a press
            // the program holds, with no held button to release. Only
            // a disconnect never queued the bytes at all.
            matches!(pty.send(Msg::Input(bytes)), Ok(()) | Err(SendError::Io(_)))
        } else {
            self.relay
                .as_ref()
                .and_then(|relay| relay.connection.as_ref())
                .is_some_and(|connection| {
                    // A closing connection takes input silently: nothing is
                    // left to receive it, so the bytes weren't delivered.
                    !connection.closing() && connection.input(&bytes).is_ok()
                })
        }
    }

    fn write(&self, bytes: impl Into<Cow<'static, [u8]>>) {
        let bytes = bytes.into();
        if !bytes.is_empty() {
            self.send(bytes);
        }
    }

    /// Type `text` at the shell's prompt without pressing Enter, once the
    /// login shell has drawn it (the cursor left the origin, then settled), so
    /// the line editor receives it as typed input rather than early typeahead.
    /// Gives up waiting after a few seconds and types anyway.
    pub fn type_when_ready(&self, text: String, cx: &mut Context<Self>) {
        let term = self.term.clone();
        cx.spawn(async move |this, cx| {
            let started = std::time::Instant::now();
            let mut last = None;
            let mut steady = 0;
            while started.elapsed() < std::time::Duration::from_secs(6) {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(100))
                    .await;
                let point = term.lock().cursor().pos;
                let moved = point.row.0 > 0 || point.col.0 > 0;
                steady = if moved && last == Some(point) {
                    steady + 1
                } else {
                    0
                };
                last = Some(point);
                if steady >= 3 {
                    break;
                }
            }
            let _ = this.update(cx, |this, cx| this.input(text.into_bytes(), cx));
        })
        .detach();
    }

    /// Scroll the display and capture the offset a pointer move maps its
    /// viewport row by at once: the pane scrolls without a paint (the
    /// wheel, a keystroke), and a move that arrives before the next one
    /// must map by the offset the scroll left — not the stale one the
    /// last paint saw, which would put a live row over the history and
    /// drop it.
    fn scroll_display(&mut self, scroll: Scroll) {
        let offset = {
            let mut term = self.term.lock();
            term.scroll_display(scroll);
            term.display_offset()
        };
        self.geometry.borrow_mut().offset = offset;
    }

    /// User input: jump back to the live screen, drop the selection, send.
    fn input(&mut self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        if self.exited {
            return;
        }
        self.scroll_display(Scroll::Bottom);
        self.term.lock().selection = None;
        self.write(bytes);
        cx.notify();
    }

    fn on_term_event(&mut self, event: RioEvent, cx: &mut Context<Self>) {
        match event {
            // A full reset (RIS) comes through as an empty title.
            RioEvent::Title(_, title) => {
                self.osc_title = (!title.is_empty()).then_some(title);
                cx.emit(TerminalEvent::TitleChanged);
            }
            RioEvent::ResetTitle => {
                self.osc_title = None;
                cx.emit(TerminalEvent::TitleChanged);
            }
            RioEvent::ClipboardStore(_, text) => {
                cx.write_to_clipboard(ClipboardItem::new_string(text))
            }
            RioEvent::ClipboardLoad(_, _, format) => {
                let text = cx
                    .read_from_clipboard()
                    .and_then(|item| item.text())
                    .unwrap_or_default();
                self.write(format(&text).into_bytes());
            }
            RioEvent::ColorRequest(_, index, format) => {
                let rgb = colors::for_index(index, self.term.lock().colors());
                self.write(format(rgb).into_bytes());
            }
            RioEvent::PtyWrite(_, text) => self.write(text.into_bytes()),
            RioEvent::TextAreaSizeRequest(_, format) => {
                let size = self.geometry.borrow().window_size();
                self.write(format(size).into_bytes());
            }
            RioEvent::UpdateGraphics { queues, .. } => {
                // Off the UI thread: a big image takes a moment to convert.
                let raw = self.images.borrow_mut().update(queues);
                if raw.is_empty() {
                    return;
                }
                cx.spawn(async move |this, cx| {
                    let converted = cx
                        .background_executor()
                        .spawn(async move { convert(raw) })
                        .await;
                    let _ = this.update(cx, |this, cx| {
                        this.images.borrow_mut().converted(converted);
                        cx.notify();
                    });
                })
                .detach();
            }
            // The engine reports each mouse mode change, and every
            // `scroll_display` too — each keystroke through `input()` and
            // each local wheel scroll — so the motion dedup starts over
            // each time: the program of a new mode hasn't heard any cell,
            // even for a change no paint could see (an off and on within
            // one output record), and a scrolled display re-hears the
            // cell under the pointer, which is harmless.
            RioEvent::MouseCursorDirty => {
                self.geometry.borrow_mut().last_mouse_cell = None;
                // Reporting off ends the program's session with the
                // mouse — the mode as it is now, which a paint may not
                // have seen — and the presses it holds go with it, or a
                // later session would hear their releases as phantoms
                // of presses it never received. A session still on
                // keeps the presses it received, scroll and all.
                if !self.term.lock().mode().intersects(Mode::MOUSE_MODE) {
                    self.reported_buttons.end_session();
                }
            }
            RioEvent::ChildExited(..) | RioEvent::CloseTerminal(_) => self.shell_exited(cx),
            // New content (`TerminalDamaged`, which redraws the pane) tells
            // this computer's shell wrote; the window-level events a pane
            // doesn't use.
            RioEvent::TerminalDamaged(_) => self.tell_shell_wrote(cx),
            _ => {}
        }
    }

    /// The shell ended (its process exited; the other machine closed it
    /// or lost it): told once.
    fn shell_exited(&mut self, cx: &mut Context<Self>) {
        if !self.exited {
            self.exited = true;
            cx.emit(TerminalEvent::Exited);
        }
    }

    /// Copy (⌘C; Ctrl+Shift+C or Ctrl+Insert off macOS): the terminal's
    /// selection to the clipboard.
    fn copy(&mut self, _: &keys::Copy, _: &mut Window, cx: &mut Context<Self>) {
        self.drop_first_interrupt(cx);
        if let Some(text) = self
            .term
            .lock()
            .selection_to_string()
            .filter(|t| !t.is_empty())
        {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    /// Paste (⌘V; Ctrl+Shift+V or Shift+Insert off macOS, Ctrl+V too on
    /// Windows): the clipboard's text to the shell, bracketed when the
    /// program asked for it; an image and no text is handed over as Ctrl+V on
    /// macOS while a full-screen program that didn’t ask for pastes runs (the
    /// alternate screen, without bracketed paste), or else saved for the shell
    /// and typed as its path so resting the pointer on the path shows the
    /// picture.
    fn paste(&mut self, _: &keys::Paste, window: &mut Window, cx: &mut Context<Self>) {
        self.drop_first_interrupt(cx);
        let Some(item) = cx.read_from_clipboard() else {
            return;
        };
        match clipboard_paste(&item) {
            ClipboardPaste::Text(text) => self.paste_text(&text, cx),
            ClipboardPaste::Images(images) => self.paste_images(images, window, cx),
            ClipboardPaste::Nothing => {}
        }
    }

    /// `host`, a path on this computer, as this pane's shell reads it.
    fn shell_side_path(&self, host: &Path) -> String {
        match (self.local_shell, self.cwd.as_deref()) {
            // This computer's shell reads the path as it is.
            (true, _) => host.to_string_lossy().into_owned(),
            // A backend's shell, as the backend reads it.
            (false, Some(cwd)) => crate::features::backend::there(cwd, host),
            // Another machine's shell has no folder here, so no backend
            // applies: the path as it is.
            (false, None) => host.to_string_lossy().into_owned(),
        }
    }

    /// Files or folders dropped on the pane from Finder: their paths typed at
    /// the prompt, escaped for the shell, the way a paste would type them. The
    /// pane takes the focus, so typing goes on. Skipped with a short notice on
    /// remote panes whose shell runs on another machine.
    fn drop_paths(&mut self, paths: &[PathBuf], window: &mut Window, cx: &mut Context<Self>) {
        if self.is_remote() {
            if !self.exited && !paths.is_empty() {
                window.push_notification(
                    Notification::info(language::text(cx, "terminal.relay.drop_paths_skipped")),
                    cx,
                );
            }
            return;
        }
        let translated: Vec<PathBuf> = paths
            .iter()
            .map(|path| PathBuf::from(self.shell_side_path(path)))
            .collect();
        let Some(text) = gentle_core::terminal_drop::dropped_paths(&translated, self.shell_kind)
        else {
            return;
        };
        self.drop_first_interrupt(cx);
        window.focus(&self.focus_handle, cx);
        self.paste_text(&text, cx);
    }

    /// `text` to the shell as a paste: bracketed when the program asked for
    /// it, otherwise with its line ends as the Return key.
    fn paste_text(&mut self, text: &str, cx: &mut Context<Self>) {
        let bracketed = self.term.lock().mode().contains(Mode::BRACKETED_PASTE);
        let bytes = if bracketed {
            // Strip ESC so pasted text cannot end the bracket early.
            let body = text.replace('\x1b', "");
            format!("\x1b[200~{body}\x1b[201~").into_bytes()
        } else {
            text.replace("\r\n", "\r").replace('\n', "\r").into_bytes()
        };
        self.input(bytes, cx);
    }

    /// Saves each image where the shell can open it and types the paths, as
    /// a text paste; the pane then shows each path as a token. On macOS, a
    /// full-screen program that didn't ask for pastes gets the image as its
    /// own Ctrl+V instead. Refused with a short notice on remote panes, whose
    /// shell runs on another machine, before anything reaches it.
    fn paste_images(&mut self, images: Vec<Vec<u8>>, window: &mut Window, cx: &mut Context<Self>) {
        if self.exited {
            return;
        }
        if self.is_remote() {
            window.push_notification(
                Notification::info(language::text(cx, "terminal.relay.paste_image_skipped")),
                cx,
            );
            return;
        }
        let mode = self.modes();
        if paste_sends_ctrl_v(
            mode.contains(Mode::ALT_SCREEN),
            mode.contains(Mode::BRACKETED_PASTE),
        ) {
            self.shell_key(keys::CTRL_V, cx);
            return;
        }
        let window = window.window_handle();
        cx.spawn(async move |this, cx| {
            // Off the UI thread: decoding and encoding a screenshot takes a moment.
            let saved = cx
                .background_executor()
                .spawn(async move { save_images(images, &std::env::temp_dir()) })
                .await;
            // A pane gone meanwhile drops `saved` with the PNGs it holds.
            let _ = window.update(cx, |_, window, cx| {
                this.update(cx, |this, cx| this.images_saved(saved, window, cx))
            });
        })
        .detach();
    }

    /// Types the saved images' paths as a text paste, each as one word, and
    /// keeps each picture for the card while the pointer rests on its path;
    /// only the newest are kept. The PNGs are the pane's from here on: they
    /// go with it. An image that couldn't be saved tells the user with a
    /// short notice.
    fn images_saved(&mut self, saved: SavedImages, window: &mut Window, cx: &mut Context<Self>) {
        let SavedImages { saved, failed } = saved;
        if failed > 0 {
            window.push_notification(
                Notification::info(language::text(cx, "terminal.image_paste.save_failed")),
                cx,
            );
        }
        let new_count = saved.len();
        let mut typed_paths = Vec::with_capacity(saved.len());
        let mut pasted = self.pasted.borrow_mut();
        for image in saved {
            // The host path stays native here, so Drop removes the local temp PNG.
            let typed = self.shell_side_path(image.path.as_ref());
            // The hitbox matches the text the pane is about to type.
            let shown = pasted_paths_text(std::slice::from_ref(&typed), self.shell_kind);
            self.temp_images.keep(image.path);
            typed_paths.push(typed);
            pasted.push(PastedImage {
                path: shown,
                image: image.image,
            });
        }
        // The pictures that go keep their PNG, which the shell may still open;
        // their textures are freed at the next repaint, as the engine's
        // dropped images are. They share the pane's image budget with the
        // engine's images: past the count, and over it, the oldest go.
        let bytes = |image: &PastedImage| image.image.width * image.image.height * 4;
        let mut images = self.images.borrow_mut();
        // An engine image's arrival since may have let pictures go.
        let evicted = std::mem::take(&mut images.pasted_evicted);
        images
            .dropped
            .extend(pasted.drain(..evicted).map(|image| image.image.image));
        // Counted once they are gone, so they are not counted twice.
        let over = pasted.len().saturating_sub(MAX_PASTED_IMAGES);
        images.pasted_removed(over, pasted[..over].iter().map(bytes).sum());
        // Only the pictures just saved are new to the count.
        let new_sizes: Vec<usize> = pasted[pasted.len() - new_count..]
            .iter()
            .map(bytes)
            .collect();
        let over = over + images.pasted_kept(&new_sizes);
        images
            .dropped
            .extend(pasted.drain(..over).map(|image| image.image.image));
        drop(images);
        drop(pasted);
        if !typed_paths.is_empty() {
            self.paste_text(&pasted_paths_text(&typed_paths, self.shell_kind), cx);
        }
    }

    /// Any key but Ctrl+C drops a first Ctrl+C waiting for its second.
    fn drop_first_interrupt(&mut self, cx: &mut Context<Self>) {
        if self.double_interrupt.reset() {
            cx.notify();
        }
    }

    /// Plain Tab is the shell's completion. The window's Root binds Tab to
    /// focus traversal, but the terminal's own binding outranks it (a deeper
    /// key context), so the key arrives here with the focus still in the pane.
    fn complete(&mut self, _: &keys::Complete, _: &mut Window, cx: &mut Context<Self>) {
        self.shell_key(keys::TAB, cx);
    }

    /// Shift+Tab is the shell's back-tab, the same way: menus and completion
    /// paging inside the shell, not reverse focus traversal.
    fn back_tab(&mut self, _: &keys::BackTab, _: &mut Window, cx: &mut Context<Self>) {
        self.shell_key(keys::BACK_TAB, cx);
    }

    /// A keystroke handed over as an action (the leader pressed twice),
    /// encoded like a key pressed here.
    fn send_keystroke(
        &mut self,
        action: &keys::SendKeystroke,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let app_cursor = self.term.lock().mode().contains(Mode::APP_CURSOR);
        if let Some(bytes) = keys::key_to_bytes(&action.0, app_cursor) {
            self.shell_key(&bytes, cx);
        }
    }

    /// A key the shell owns, sent once. A composition in progress keeps it,
    /// as it keeps every other key in `on_key_down`.
    fn shell_key(&mut self, bytes: &[u8], cx: &mut Context<Self>) {
        if self.marked.is_some() {
            cx.propagate();
            return;
        }
        self.input(bytes.to_vec(), cx);
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let ks = &event.keystroke;
        let interrupt = self.marked.is_none() && keys::is_interrupt(ks);
        if !interrupt {
            self.drop_first_interrupt(cx);
        }
        // Composition in progress or plain text: the input handler delivers it.
        if self.marked.is_some()
            || keys::is_text_input(ks)
            || (cfg!(windows) && keys::altgr_composes(ks, event.prefer_character_input))
        {
            return;
        }
        let app_cursor = self.term.lock().mode().contains(Mode::APP_CURSOR);
        if let Some(bytes) = keys::key_to_bytes(ks, app_cursor) {
            // The interrupt always reaches the shell, the closing press too.
            let outcome = if interrupt {
                self.press_interrupt(event.is_held, cx)
            } else {
                Outcome::Interrupt
            };
            self.input(bytes, cx);
            cx.stop_propagation();
            if outcome == Outcome::Close {
                cx.emit(TerminalEvent::CloseRequested);
            }
        }
    }

    /// A Ctrl+C: at an idle prompt the first one shows the close hint for
    /// [`double_interrupt::WINDOW`] and a second within it closes the pane.
    /// The shell is asked before the interrupt goes out, so a press that
    /// stops a running command never arms the close.
    fn press_interrupt(&mut self, held: bool, cx: &mut Context<Self>) -> Outcome {
        let idle = !held && !self.exited && self.shell_idle.as_ref().is_some_and(ShellIdle::idle);
        let now = Instant::now();
        let outcome = self.double_interrupt.press(now, idle, held);
        if outcome == Outcome::Hint {
            self.close_hints += 1;
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(double_interrupt::WINDOW)
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if this.double_interrupt.armed() == Some(now) {
                        this.double_interrupt.reset();
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        cx.notify();
        outcome
    }

    fn grid_point(&self, position: Point<Pixels>) -> (Pos, Side) {
        let (row, col, side) = self.geometry.borrow().cell_at(position);
        let offset = self.term.lock().display_offset() as i32;
        (Pos::new(Line(row as i32 - offset), Column(col)), side)
    }

    fn mouse_button(button: MouseButton) -> Option<u8> {
        match button {
            MouseButton::Left => Some(0),
            MouseButton::Middle => Some(1),
            MouseButton::Right => Some(2),
            _ => None,
        }
    }

    /// Report `button` at `position` to the shell's program when it asked
    /// for mouse reporting, through [`Self::write`]'s path so a relay pane
    /// reports too. `motion` tells whether `button` is a motion code, whose
    /// drag and motion bits are re-checked on the mode as it is now: a
    /// program that switched, say, from all-motion (1003) to click-only
    /// (1000) before the pane's next paint must not hear the motion its
    /// stale paint promised. The program's screen cell it heard (the pane's
    /// view of it, offset by the scrollback it shows), or `None` when it
    /// heard nothing: it asked for no mouse reporting — or none any more,
    /// the pane's paint not yet telling so — its shell exited, the pointer
    /// is over the scrollback (a press there isn't the program's), a motion
    /// its live mode no longer takes, or nothing was left to receive the
    /// bytes — while a release still reaches it, at its screen's top row.
    fn report_mouse(
        &self,
        mode: Mode,
        position: Point<Pixels>,
        modifiers: Modifiers,
        button: u8,
        release: bool,
        motion: bool,
    ) -> Option<(usize, usize)> {
        if self.exited || !mode.intersects(Mode::MOUSE_MODE) {
            return None;
        }
        let term = self.term.lock();
        // The mode as it is now, not as it was painted: the program may
        // have turned reporting off since, before the pane repainted.
        let mode = term.mode();
        if !mode.intersects(Mode::MOUSE_MODE) {
            return None;
        }
        // A motion's drag and motion bits on that mode too, with a
        // cell that changed (the caller saw to that) and a held drag
        // in `button` (35: none): a click-only program never hears
        // motion, however its stale paint promised it.
        if motion
            && !gentle_core::terminal_mouse::report_motion(
                mode.contains(Mode::MOUSE_DRAG),
                mode.contains(Mode::MOUSE_MOTION),
                button != 35,
                true,
            )
        {
            return None;
        }
        let (row, col, _) = self.geometry.borrow().cell_at(position);
        let offset = term.display_offset();
        drop(term);
        let row = match row.checked_sub(offset) {
            Some(row) => row,
            None if release => 0,
            None => return None,
        };
        let code = button | (u8::from(modifiers.alt) * 8) | (u8::from(modifiers.control) * 16);
        let bytes = gentle_core::terminal_mouse::encode(
            mode.contains(Mode::SGR_MOUSE),
            mode.contains(Mode::UTF8_MOUSE),
            code,
            col,
            row,
            release,
        )?;
        self.send(bytes.into()).then_some((row, col))
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mode = self.term.lock().mode();
        // A press the program actually receives belongs to it; one it can't
        // (mouse reporting off, Shift held, or nothing left to receive it)
        // falls through to the pane's own focus and selection.
        let mut reported = None;
        let button = Self::mouse_button(event.button);
        if let Some(button) = button
            && mode.intersects(Mode::MOUSE_MODE)
            && !event.modifiers.shift
        {
            reported =
                self.report_mouse(mode, event.position, event.modifiers, button, false, false);
            if let Some(cell) = reported {
                self.reported_buttons.press(button);
                self.geometry.borrow_mut().last_mouse_cell = Some(cell);
            }
        }
        // The press the program didn't receive is a gesture of the pane's
        // own: its release ends that gesture, never one the program holds
        // (a Shift+right press must not let go of a reported left drag).
        if let Some(button) = button.filter(|_| reported.is_none()) {
            self.reported_buttons.local_press(button);
        }
        if reported.is_some() {
            // A press the program received clears a selection the pane
            // finished, but never one its own gesture is still making:
            // the next move of a Shift drag in progress still has it to
            // extend. A reported Left press, though, proves the pane's
            // own Left gesture is over — its release was missed, the pane
            // not rendered to hear it — so the selecting it left is stale:
            // it ends, the old selection clears like one a reported click
            // always cleared, and the drag that follows reports to the
            // program instead of extending it.
            if button == Some(0) && self.selecting {
                self.end_selecting(cx);
            }
            if !self.selecting && self.term.lock().selection.take().is_some() {
                cx.notify();
            }
            window.focus(&self.focus_handle, cx);
            cx.stop_propagation();
            return;
        }
        if event.button != MouseButton::Left {
            return;
        }
        window.focus(&self.focus_handle, cx);
        let (point, side) = self.grid_point(event.position);
        let mut term = self.term.lock();
        match term.selection.as_mut() {
            Some(selection) if event.modifiers.shift => selection.update(point, side),
            _ => {
                let ty = match event.click_count {
                    2 => SelectionType::Semantic,
                    n if n >= 3 => SelectionType::Lines,
                    _ => SelectionType::Simple,
                };
                term.selection = Some(Selection::new(ty, point, side));
            }
        }
        drop(term);
        self.selecting = true;
        cx.notify();
    }

    /// A press the window delivered outside the pane — another pane's
    /// or the window chrome's own gesture, whose press this pane's own
    /// listener never saw: recorded per button, so its release,
    /// wherever it lands, is known as that gesture's end, never
    /// reconciled as the misnamed release of a drag this pane holds
    /// (on macOS, a Right pressed elsewhere and released over the
    /// pane would otherwise end this pane's Left drag mid-gesture).
    fn on_mouse_down_out(
        &mut self,
        event: &MouseDownEvent,
        _: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        if let Some(button) = Self::mouse_button(event.button) {
            self.reported_buttons.press_out(button);
        }
    }

    /// A move with no button down, where the platform reliably reports
    /// no button when none is held (Wayland reports none after the first
    /// release of a chord, which is still held): the pane's own gestures
    /// are over — a release that never arrived under a name it could
    /// reconcile, let go outside the pane as the renamed other button's
    /// (macOS swaps the pair once Ctrl is added) — so their stale bits
    /// end with the move, and the selection gesture the pane still holds
    /// is over: its completed selection stays, and the hover and motion
    /// the stuck gesture blocked reach the program again.
    fn end_stale_local_gesture(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if event.pressed_button.is_none() && cfg!(any(target_os = "macos", target_os = "windows")) {
            self.reported_buttons.end_local_gestures();
            if self.selecting {
                self.end_selecting(cx);
            }
        }
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.end_stale_local_gesture(event, cx);
        self.recover_missed_releases(event);
        // A pasted path under the pointer shows its picture, in mouse mode
        // too: the card is the pane's own, and a move is the only thing
        // that tells it where the pointer is.
        self.pointer.set(Some(event.position));
        if !self.selecting {
            let hovered = hovered_path(&self.path_bounds.borrow(), event.position);
            if hovered != *self.hovered.borrow() {
                *self.hovered.borrow_mut() = hovered;
                cx.notify();
            }
        }
        if !self.selecting && !event.modifiers.shift {
            self.report_mouse_motion(event, false);
            return;
        }
        if !self.selecting || event.pressed_button != Some(MouseButton::Left) {
            return;
        }
        let (point, side) = self.grid_point(event.position);
        if let Some(selection) = self.term.lock().selection.as_mut() {
            selection.update(point, side);
        }
        cx.notify();
    }

    /// A move the window delivers while the pointer is outside the pane,
    /// which its paint-time listener hands it here: GPUI calls
    /// [`Self::on_mouse_move`] only while the pane is hovered, so without
    /// this a drag the program holds would fall silent the moment it
    /// crossed the pane's edge, until its release. Out there only such a
    /// drag is worth hearing, at the cell the position clamps to — hover
    /// and the pane's own gestures (Shift, a selection) never are, like
    /// other terminals.
    fn on_mouse_move_out(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        self.end_stale_local_gesture(event, cx);
        self.recover_missed_releases(event);
        if !self.selecting && !event.modifiers.shift {
            self.report_mouse_motion(event, true);
        }
    }

    /// The releases of presses whose releases never reached the pane —
    /// let go outside it under a name it couldn't reconcile, while it
    /// wasn't rendered to hear them, or with the window's pointer
    /// focus, which their platform never hands back: the program hears
    /// them released at `position`, and the cell the last one leaves
    /// the pointer at is the one it heard, so a move within it isn't
    /// one it hasn't.
    fn report_missed_releases(&mut self, position: Point<Pixels>, modifiers: Modifiers) {
        let missed = self.reported_buttons.missed_releases();
        if missed.is_empty() {
            return;
        }
        let mode = self.term.lock().mode();
        for button in missed {
            // The missed release tells the program where the pointer
            // is, as a delivered one does.
            if let Some(cell) = self.report_mouse(mode, position, modifiers, button, true, false) {
                self.geometry.borrow_mut().last_mouse_cell = Some(cell);
            }
        }
    }

    /// The buttonless move's recovery of missed releases, run by both move
    /// handlers before their Shift and selection gates: the presses the
    /// program holds — whose releases never reached the pane — end with
    /// the move however it is decorated, for a Shift held over it must
    /// not keep a press the program already received waiting for a
    /// release that never comes; the gates still keep the pane's own
    /// gestures out of the program's new motion. Only where a buttonless
    /// move means nothing is down: Wayland reports no button after the
    /// first release of a chord, which is still a held drag.
    fn recover_missed_releases(&mut self, event: &MouseMoveEvent) {
        if event.pressed_button.is_none() && cfg!(any(target_os = "macos", target_os = "windows")) {
            self.report_missed_releases(event.position, event.modifiers);
        }
    }

    /// Report a pointer move to the program when it asked for mouse
    /// reporting: the drag motion of a press it holds, or the hover
    /// motion it asked for with nothing held — the releases of presses
    /// whose releases never reached the pane are the handlers' own
    /// recovery, run before the gates that keep the pane's own gestures
    /// from the program. `outside` tells a move the
    /// pointer delivered from beyond the pane's bounds, which only a
    /// drag the program holds is worth reporting: hover stays where the
    /// pointer is, inside the pane, and the pane's own gestures are its
    /// own.
    fn report_mouse_motion(&mut self, event: &MouseMoveEvent, outside: bool) {
        let button = event.pressed_button.and_then(Self::mouse_button);
        // The drag the program holds decides the move — a press it holds,
        // whichever name the move's button carries — and nothing else is
        // worth hearing from outside the pane: hover is the pane's own.
        let held = self.reported_buttons.motion_code(button) != 35;
        // The mode as last painted, for pace: moves come at the display's
        // rate, and the terminal's lock would make each wait for the
        // shell's output. Hover keeps that fast path; a drag the program
        // holds goes on to the mode as it is now — a program that
        // upgraded click-only (1000) to drag reporting (1002) before the
        // pane's next paint must not lose the drag's motion between its
        // press and its release, and the lock that live mode costs is
        // [`Self::report_mouse`]'s own, taken anyway once a motion is
        // deliverable.
        let painted = self.geometry.borrow().mode;
        if !held && (outside || !painted.intersects(Mode::MOUSE_MODE)) {
            return;
        }
        // A relay pane with nothing left to receive reports — its
        // connection gone, or closing while its user ends the
        // terminal — has none worth the terminal's lock either.
        if self.relay.as_ref().is_some_and(|relay| {
            relay
                .connection
                .as_ref()
                .is_none_or(|connection| connection.closing())
        }) {
            return;
        }
        let motion_code = self.reported_buttons.motion_code(button);
        let (row, col, _) = self.geometry.borrow().cell_at(event.position);
        let (offset, last) = {
            let geometry = self.geometry.borrow();
            (geometry.offset, geometry.last_mouse_cell)
        };
        // The program's screen cell under the pointer — the view's row
        // minus the scrollback the last paint showed, no cell of its
        // screen over the history — so a move within the cell it last
        // heard isn't reported twice; the same view cell over another
        // scroll offset is another cell of its screen, and reports.
        // The history has no cell to report, and a report for it isn't
        // worth the terminal's lock either. A position outside the pane
        // clamps to the cell at its edge, its last.
        let Some(cell) = row.checked_sub(offset).map(|row| (row, col)) else {
            return;
        };
        if Some(cell) == last {
            return;
        }
        if motion_code == 35 {
            // Hover, nothing held: only over the pane, and on the mode as
            // last painted.
            if !outside
                && gentle_core::terminal_mouse::report_motion(
                    painted.contains(Mode::MOUSE_DRAG),
                    painted.contains(Mode::MOUSE_MOTION),
                    false,
                    true,
                )
                && let Some(reported) = self.report_mouse(
                    painted,
                    event.position,
                    event.modifiers,
                    motion_code,
                    false,
                    true,
                )
            {
                self.geometry.borrow_mut().last_mouse_cell = Some(reported);
            }
            return;
        }
        // A drag the program holds decides its motion on the mode as it
        // is now, not as the pane last painted it: the program's own
        // upgrade (1000 to 1002) or downgrade (1003 to 1000) since the
        // paint is what it answers, as [`Self::report_mouse`]'s live
        // re-check answers it.
        let mode = self.term.lock().mode();
        if let Some(reported) = self.report_mouse(
            mode,
            event.position,
            event.modifiers,
            motion_code,
            false,
            true,
        ) {
            // Only a motion the program received counts: one it
            // couldn't (the scrollback under the pointer, its mode
            // since turned off) leaves the cell eligible again.
            self.geometry.borrow_mut().last_mouse_cell = Some(reported);
        }
    }

    fn on_mouse_up(&mut self, event: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.release_buttons(event, true, cx);
    }

    /// A release outside the pane, which the window delivers anyway: it
    /// may end this pane's own drag, but it may as well belong to
    /// another pane's gesture, whose press this pane never saw — so out
    /// there a name the pane knows lets go of what it holds, and no
    /// renaming is reconciled on another pane's word.
    fn on_mouse_up_out(&mut self, event: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.release_buttons(event, false, cx);
    }

    /// The window reports the pointer left it. Where the platform's
    /// leave ends what the program holds — native Wayland delivers a
    /// button's release only to the surface the pointer is on, and it
    /// takes that focus with the leave (an overview or a workspace
    /// switch grabbing the pointer mid-drag; X11 never runs here,
    /// its grab keeps a held drag's events — the release included —
    /// coming after the leave it reports at the window's edge) — no
    /// release ever follows, so the presses the program holds are let
    /// go of, at the cell the pointer left at: without that the program
    /// sees its drag on every hover until its next click. The same
    /// focus took the pane's own Left gesture — a Shift selection,
    /// whose release never arrives either — so its stale bit goes
    /// with them and the gesture ends, keeping the selection its drag
    /// completed. Elsewhere the leave leaves the drag live — macOS
    /// keeps a drag's moves and its release coming after it — so
    /// nothing is let go of.
    fn on_mouse_exited(&mut self, event: &MouseExitEvent, cx: &mut Context<Self>) {
        if self.leave_releases_held {
            self.report_missed_releases(event.position, event.modifiers);
            self.reported_buttons.end_local_gestures();
            if self.selecting {
                self.end_selecting(cx);
            }
        }
    }

    /// The release of `event`, over the pane (`hovered`) or outside it.
    /// Over the pane, a release GPUI renamed (macOS turns Ctrl+click's
    /// buttons into each other's) still ends the gesture it belongs to;
    /// outside, only a name the pane knows does. A left release always
    /// ends the pane's selecting, whether it released a reported press
    /// or not — and so does the renamed release of the pane's own Left
    /// gesture (a Shift selection): motion reporting must not stay off
    /// waiting for a release that never arrives named left.
    fn release_buttons(&mut self, event: &MouseUpEvent, hovered: bool, cx: &mut Context<Self>) {
        let released = Self::mouse_button(event.button)
            .map(|button| {
                if hovered {
                    self.reported_buttons.release(button)
                } else {
                    self.reported_buttons.release_out(button)
                }
            })
            .unwrap_or_default();
        if !released.reported.is_empty() {
            let mode = self.term.lock().mode();
            for button in released.reported {
                // The release told the program where the pointer is: a
                // move within its cell isn't one it hasn't heard, and
                // the first move into the cell an earlier press was at
                // is.
                if let Some(cell) =
                    self.report_mouse(mode, event.position, event.modifiers, button, true, false)
                {
                    self.geometry.borrow_mut().last_mouse_cell = Some(cell);
                }
            }
        }
        if event.button != MouseButton::Left && !released.local_left {
            return;
        }
        self.end_selecting(cx);
    }

    /// The pane's own Left gesture ended — its release arrived, or a
    /// buttonless move found it stale: selecting is over, the empty
    /// selection a click leaves goes with it, and the selection a drag
    /// made stays.
    fn end_selecting(&mut self, cx: &mut Context<Self>) {
        self.selecting = false;
        let mut term = self.term.lock();
        if term.selection.as_ref().is_some_and(|s| s.is_empty()) {
            term.selection = None;
        }
        drop(term);
        cx.notify();
    }

    /// The pointer left the pane: where it was is forgotten, whether or not
    /// a pasted path was hovered, and none is hovered any more.
    fn on_hover(&mut self, hovered: &bool, _: &mut Window, cx: &mut Context<Self>) {
        if !*hovered {
            self.pointer.set(None);
            if self.hovered.borrow().is_some() {
                *self.hovered.borrow_mut() = None;
                cx.notify();
            }
        }
    }

    fn on_scroll_event(
        &mut self,
        event: &ScrollEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let line_height = f32::from(self.cell_size(window).size.height).max(1.);
        self.scroll_accum += f32::from(event.delta.pixel_delta(px(line_height)).y);
        let lines = (self.scroll_accum / line_height).trunc() as i32;
        if lines == 0 {
            return;
        }
        self.scroll_accum -= lines as f32 * line_height;
        let mode = self.term.lock().mode();
        if mode.intersects(Mode::MOUSE_MODE) && mode.contains(Mode::SGR_MOUSE) {
            let (row, col, _) = self.geometry.borrow().cell_at(event.position);
            let button = if lines > 0 { 64 } else { 65 };
            let report = format!("\x1b[<{button};{};{}M", col + 1, row + 1);
            self.write(report.repeat(lines.unsigned_abs() as usize).into_bytes());
        } else if mode.contains(Mode::ALT_SCREEN | Mode::ALTERNATE_SCROLL) {
            let app_cursor = mode.contains(Mode::APP_CURSOR);
            let arrow = match (lines > 0, app_cursor) {
                (true, true) => "\x1bOA",
                (true, false) => "\x1b[A",
                (false, true) => "\x1bOB",
                (false, false) => "\x1b[B",
            };
            self.write(arrow.repeat(lines.unsigned_abs() as usize).into_bytes());
        } else {
            self.scroll_display(Scroll::Delta(lines));
            cx.notify();
        }
    }

    /// Pixel bounds of the cursor cell, for IME candidate windows.
    fn cursor_bounds(&self) -> Bounds<Pixels> {
        let geometry = self.geometry.borrow();
        let term = self.term.lock();
        let point = term.cursor().pos;
        let row = point.row.0 + term.display_offset() as i32;
        let origin = geometry.origin
            + gpui_kit::point(
                geometry.cell.width * point.col.0 as f32,
                geometry.cell.height * row.max(0) as f32,
            );
        Bounds::new(origin, geometry.cell)
    }
}

impl EntityInputHandler for TerminalView {
    fn text_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        None
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let end = self.marked.as_ref().map_or(0, |m| m.encode_utf16().count());
        Some(UTF16Selection {
            range: end..end,
            reversed: false,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|m| 0..m.encode_utf16().count())
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.marked = None;
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marked = None;
        self.input(text.as_bytes().to_vec(), cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        new_text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marked = (!new_text.is_empty()).then(|| new_text.to_string());
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(self.cursor_bounds())
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

// ── Painting ───────────────────────────────────────────────────────────────

/// The terminal cell and whether the font fills it evenly. A font that isn't
/// monospace (a proportional fallback, or the user's choice) still gets every
/// glyph on its cell, painted one by one.
#[derive(Clone, Copy)]
struct CellMetrics {
    size: Size<Pixels>,
    monospace: bool,
}

/// Narrow, wide and punctuation glyphs whose advances differ in any
/// proportional font.
const MONOSPACE_PROBES: [char; 3] = ['i', 'W', '.'];

/// Whether every probed advance matches the cell width (within rounding).
fn same_advance(width: Pixels, probes: &[Pixels]) -> bool {
    let width = f32::from(width);
    let tolerance = (width * 0.01).max(0.01);
    probes
        .iter()
        .all(|probe| (f32::from(*probe) - width).abs() <= tolerance)
}

/// A horizontal run of text painted from one origin.
struct Batch {
    row: usize,
    col: usize,
    text: String,
    runs: Vec<TextRun>,
    /// Undecorated spaces seen after the last glyph; only materialized when
    /// another glyph follows on the same row.
    pending_spaces: usize,
    next_col: usize,
    ascii: bool,
}

struct CursorPaint {
    bounds: Bounds<Pixels>,
    shape: CursorShape,
    focused: bool,
}

struct Frame {
    backgrounds: Vec<(Bounds<Pixels>, Hsla)>,
    batches: Vec<Batch>,
    /// Box-drawing glyphs the terminal draws itself (row, col, glyph, color),
    /// so their lines join across rows at any line spacing.
    boxes: Vec<(usize, usize, char, Hsla)>,
    /// What the pane draws beyond those lines (dashed, double and diagonal
    /// lines, Block Elements): the shape, the cell's size, where, in its color.
    shapes: Vec<ShapePaint>,
    cursor: Option<CursorPaint>,
    origin: Point<Pixels>,
    cell: Size<Pixels>,
    /// The images this frame shows, in the engine's layers.
    images: Vec<ImagePaint>,
    /// The pasted pictures, for their cards.
    paths: Vec<PathPaint>,
    /// Where the frame painted each pasted path, with its image.
    path_bounds: PathBounds,
    /// The pasted image whose path the pointer is on, and the rectangle.
    hovered: Option<Hovered>,
    /// Images the engine dropped since the last repaint; their textures
    /// are freed when this frame is painted.
    freed: Vec<Arc<RenderImage>>,
}

impl Frame {
    /// Where a batch is painted: always on its cell of the grid.
    fn batch_origin(&self, batch: &Batch) -> Point<Pixels> {
        self.origin
            + gpui_kit::point(
                self.cell.width * batch.col as f32,
                self.cell.height * batch.row as f32,
            )
    }
}

#[derive(Clone, PartialEq)]
struct RunStyle {
    color: Hsla,
    bold: bool,
    italic: bool,
    underline: bool,
    undercurl: bool,
    strike: bool,
}

impl RunStyle {
    fn run(&self, len: usize) -> TextRun {
        let mut font = mono_font();
        if self.bold {
            font.weight = FontWeight::BOLD;
        }
        if self.italic {
            font.style = FontStyle::Italic;
        }
        TextRun {
            len,
            font,
            color: self.color,
            background_color: None,
            underline: (self.underline || self.undercurl).then(|| UnderlineStyle {
                thickness: px(1.),
                color: Some(self.color),
                wavy: self.undercurl,
            }),
            strikethrough: self.strike.then(|| StrikethroughStyle {
                thickness: px(1.),
                color: Some(self.color),
            }),
        }
    }

    fn matches(&self, run: &TextRun) -> bool {
        run.color == self.color
            && (run.font.weight == FontWeight::BOLD) == self.bold
            && (run.font.style == FontStyle::Italic) == self.italic
            && run.underline.is_some() == (self.underline || self.undercurl)
            && run.underline.is_some_and(|u| u.wavy) == self.undercurl
            && run.strikethrough.is_some() == self.strike
    }
}

impl Batch {
    fn new(row: usize, col: usize, ascii: bool) -> Self {
        Self {
            row,
            col,
            text: String::new(),
            runs: Vec::new(),
            pending_spaces: 0,
            next_col: col,
            ascii,
        }
    }

    fn push(&mut self, text: &str, style: &RunStyle, width: usize) {
        if self.pending_spaces > 0 {
            // Blank cells between glyphs: never underlined or struck through.
            let plain = RunStyle {
                underline: false,
                undercurl: false,
                strike: false,
                ..style.clone()
            };
            self.text
                .extend(std::iter::repeat_n(' ', self.pending_spaces));
            self.push_run(self.pending_spaces, &plain);
            self.next_col += self.pending_spaces;
            self.pending_spaces = 0;
        }
        self.text.push_str(text);
        self.push_run(text.len(), style);
        self.next_col += width;
    }

    /// The last `len` bytes of text drawn in `style`.
    fn push_run(&mut self, len: usize, style: &RunStyle) {
        match self.runs.last_mut() {
            Some(last) if style.matches(last) => last.len += len,
            _ => self.runs.push(style.run(len)),
        }
    }
}

/// A cell the pane draws beyond its box-drawing lines (a dashed, double or
/// diagonal line, or a Block Element): the shape, the cell's size, where, in
/// its color.
struct ShapePaint {
    shape: boxdrawing::Shape,
    cell: Size<Pixels>,
    at: Point<Pixels>,
    color: Hsla,
}

fn build_frame(
    term: &mut Crosswords<Listener>,
    images: &mut ImageStore,
    pasted: &mut PastedPaths,
    hovered: Option<Hovered>,
    origin: Point<Pixels>,
    metrics: CellMetrics,
    focused: bool,
) -> Frame {
    let cell = metrics.size;
    // The whole grid, every time: the frame is rebuilt on each repaint.
    let overrides = *term.colors();
    let mut palette = colors::FrameColors::new(&overrides);
    let mut rows = Vec::new();
    let mut row_styles = Vec::new();
    let mut extras = Default::default();
    term.snapshot_visible(
        &TerminalDamage::Full,
        &mut rows,
        &mut row_styles,
        &mut extras,
    );
    // The PTY thread holds its next wake-up back until the renderer has
    // taken the damage; this snapshot is that.
    term.damage_event_in_flight = false;
    let offset = term.display_offset() as i32;
    let selection = term.selection.as_ref().and_then(|s| s.to_range(term));
    let cursor = term.cursor();
    let cursor_visible = cursor.content != CursorShape::Hidden;
    let solid_cursor = focused && cursor_visible && cursor.content == CursorShape::Block;
    let selection_bg = {
        let mut c = ui::petal();
        c.a = 0.32;
        c
    };
    let cursor_text = colors::hsla(colors::background_default());

    let mut frame = Frame {
        backgrounds: Vec::new(),
        batches: Vec::new(),
        boxes: Vec::new(),
        shapes: Vec::new(),
        cursor: None,
        origin,
        cell,
        images: Vec::new(),
        paths: Vec::new(),
        path_bounds: Vec::new(),
        hovered,
        freed: std::mem::take(&mut images.dropped),
    };
    // Each pasted path's cells, for the pointer and its card; the path's
    // glyphs stay as they are.
    let path_fg = palette.foreground(AnsiColor::Named(NamedColor::Foreground), false);
    let style = || RunStyle {
        color: path_fg,
        bold: false,
        italic: false,
        underline: false,
        undercurl: false,
        strike: false,
    };
    for span in pasted.spans.get(&rows, pasted.images) {
        let Some(picture) = pasted.images.get(span.image) else {
            continue;
        };
        frame.paths.push(PathPaint {
            index: span.image,
            image: picture.image.image.clone(),
            natural: (picture.image.width, picture.image.height),
            style: style(),
        });
        // Each run of the path's cells is hovered on its own: a path that soft-
        // wraps is hovered on each of its rows.
        for &(row, col, count) in &span.parts {
            let bounds = Bounds::new(
                origin + gpui_kit::point(cell.width * col as f32, cell.height * row as f32),
                size(cell.width * count as f32, cell.height),
            );
            frame.path_bounds.push((bounds, span.image));
        }
    }
    let columns = rows.first().map_or(0, |cells| cells.inner.len());
    let hidden = vec![vec![false; columns]; rows.len()];
    let mut bg_run: Option<(usize, usize, usize, Hsla)> = None; // row, start col, end col, color
    let mut batch: Option<Batch> = None;
    let cell_origin = |row: usize, col: usize| {
        origin + gpui_kit::point(cell.width * col as f32, cell.height * row as f32)
    };

    let flush_bg = |frame: &mut Frame, run: Option<(usize, usize, usize, Hsla)>| {
        if let Some((row, start, end, color)) = run {
            let bounds = Bounds::new(
                cell_origin(row, start),
                size(cell.width * (end - start) as f32, cell.height),
            );
            frame.backgrounds.push((bounds, color));
        }
    };

    for (row, cells) in rows.iter().enumerate() {
        let styles = &row_styles[row];
        for (col, square) in cells.inner.iter().enumerate() {
            let width = match square.wide() {
                // The second cell of a wide character, and its line wrap.
                Wide::Spacer | Wide::LeadingSpacer => continue,
                Wide::Wide => 2,
                Wide::Narrow => 1,
            };
            let point = Pos::new(Line(row as i32 - offset), Column(col));
            let style = styles[col];
            let flags = style.flags;
            let hidden = hidden[row][col];

            let mut fg = palette.foreground(style.fg, flags.contains(StyleFlags::DIM));
            let mut bg = palette.background(style.bg);
            if flags.contains(StyleFlags::INVERSE) {
                let new_bg = fg;
                fg = bg.unwrap_or(cursor_text);
                bg = Some(new_bg);
            }
            if selection.is_some_and(|s| s.contains(point)) {
                bg = Some(selection_bg);
            }
            let is_cursor = cursor_visible && point == cursor.pos;
            if is_cursor {
                let row_px = cell_origin(row, col);
                frame.cursor = Some(CursorPaint {
                    bounds: Bounds::new(row_px, size(cell.width * width as f32, cell.height)),
                    shape: cursor.content,
                    focused,
                });
                if solid_cursor {
                    fg = cursor_text;
                }
            }
            if flags.contains(StyleFlags::HIDDEN) {
                fg.a = 0.;
            }

            // Backgrounds, merged per row.
            match (&mut bg_run, bg) {
                (Some((r, _, end, color)), Some(c)) if *r == row && *end == col && *color == c => {
                    *end = col + width
                }
                (_, Some(c)) => {
                    flush_bg(&mut frame, bg_run.take());
                    bg_run = Some((row, col, col + width, c));
                }
                (_, None) => flush_bg(&mut frame, bg_run.take()),
            }

            // Text.
            let decorated =
                !hidden && flags.intersects(StyleFlags::ALL_UNDERLINES | StyleFlags::STRIKEOUT);
            // A Unicode image placeholder shows its image and a token's path
            // shows its picture, never a glyph.
            let placeholder = square.c() == KITTY_PLACEHOLDER;
            let c = if placeholder || hidden {
                ' '
            } else {
                square.c()
            };
            let blank = (c == ' ' || c == '\0' || c == '\t') && !decorated;
            let contiguous = batch
                .as_ref()
                .is_some_and(|b| b.row == row && b.next_col + b.pending_spaces == col);
            if blank {
                if let Some(b) = batch.as_mut().filter(|_| contiguous) {
                    b.pending_spaces += width;
                }
                continue;
            }
            if width == 1 && !decorated && square.extras_id_checked().is_none() {
                if box_drawing::is_box_drawing(c) {
                    frame.boxes.push((row, col, c, fg));
                    continue;
                }
                if let Some(shape) = boxdrawing::shape(c) {
                    frame.shapes.push(ShapePaint {
                        shape,
                        cell,
                        at: cell_origin(row, col),
                        color: fg,
                    });
                    continue;
                }
            }
            // A cell's text on the stack; only one with combining marks
            // allocates.
            let c = if c == '\0' { ' ' } else { c };
            let mut utf8 = [0u8; 4];
            let combined: String;
            let text: &str = match square.extras_id_checked().and_then(|id| extras.get(&id)) {
                Some(extra) if !placeholder && !extra.zerowidth.is_empty() => {
                    combined = std::iter::once(c)
                        .chain(extra.zerowidth.iter().copied())
                        .collect();
                    &combined
                }
                _ => c.encode_utf8(&mut utf8),
            };
            let ascii = text.is_ascii() && width == 1;
            let style = RunStyle {
                color: fg,
                bold: flags.contains(StyleFlags::BOLD),
                italic: flags.contains(StyleFlags::ITALIC),
                underline: flags.intersects(
                    StyleFlags::UNDERLINE
                        | StyleFlags::DOUBLE_UNDERLINE
                        | StyleFlags::DOTTED_UNDERLINE
                        | StyleFlags::DASHED_UNDERLINE,
                ),
                undercurl: flags.contains(StyleFlags::UNDERCURL),
                strike: flags.contains(StyleFlags::STRIKEOUT),
            };
            // Non-ASCII glyphs (wide chars, box drawing, fallback fonts) get their
            // own origin so they never push the rest of the row off the grid; with
            // a font that isn't monospace, every glyph does.
            let joins =
                metrics.monospace && contiguous && ascii && batch.as_ref().is_some_and(|b| b.ascii);
            if !joins {
                if let Some(done) = batch.take() {
                    frame.batches.push(done);
                }
                batch = Some(Batch::new(row, col, ascii));
            }
            if let Some(b) = batch.as_mut() {
                b.push(text, &style, width);
            }
        }
    }
    flush_bg(&mut frame, bg_run.take());
    if let Some(done) = batch.take() {
        frame.batches.push(done);
    }
    let viewport = OverlayViewport {
        cell_width: f32::from(cell.width),
        cell_height: f32::from(cell.height),
        origin_x: f32::from(origin.x),
        origin_y: f32::from(origin.y),
        // Rows as the engine counts them: from the first line ever printed.
        history_size: term.lines_evicted() as i64 + term.history_size() as i64,
        display_offset: term.display_offset() as i64,
        screen_lines: rows.len() as i64,
    };
    let combining = |square: &Square| {
        square
            .extras_id_checked()
            .and_then(|id| extras.get(&id))
            .map_or_else(Vec::new, |extra| extra.zerowidth.clone())
    };
    frame.images = image_paints(term, images, &rows, &row_styles, combining, &viewport);
    frame
}

fn paint_frame(
    frame: Frame,
    bounds: Bounds<Pixels>,
    font_size: Pixels,
    window: &mut Window,
    cx: &mut App,
) {
    let cursor_color = ui::petal_active();
    let text_system = window.text_system().clone();
    let shaped = |text: &str, style: &RunStyle| {
        let runs = [style.run(text.chars().count())];
        text_system.shape_line(text.to_string().into(), font_size, &runs, None)
    };
    // One layer for the grid: a screen of text is thousands of glyphs, and
    // each took its own place in the window's draw order on every frame
    // the shell wrote. Within it backgrounds still go under the text.
    window.paint_layer(|window| {
        paint_images(&frame.images, ImageLayer::Background, window);
        for (bounds, color) in &frame.backgrounds {
            window.paint_quad(fill(*bounds, *color));
        }
        paint_images(&frame.images, ImageLayer::BelowText, window);
        if let Some(cursor) = frame
            .cursor
            .as_ref()
            .filter(|c| c.focused && c.shape == CursorShape::Block)
        {
            window.paint_quad(quad(
                cursor.bounds,
                px(2.),
                cursor_color,
                px(0.),
                transparent_black(),
                BorderStyle::default(),
            ));
        }
        for batch in &frame.batches {
            let origin = frame.batch_origin(batch);
            let line =
                text_system.shape_line(batch.text.clone().into(), font_size, &batch.runs, None);
            let _ = line.paint(origin, frame.cell.height, TextAlign::Left, None, window, cx);
        }
        paint_boxes(&frame, font_size, window);
        for shape in &frame.shapes {
            boxdrawing::paint(shape.shape, shape.cell, shape.color, shape.at, window);
        }
        paint_images(&frame.images, ImageLayer::AboveText, window);
    });
    if let Some(hovered) = frame.hovered {
        paint_card(
            &frame.paths,
            frame.cell,
            hovered,
            bounds,
            &shaped,
            window,
            cx,
        );
    }
    if let Some(cursor) = frame.cursor.as_ref() {
        let b = cursor.bounds;
        match (cursor.focused, cursor.shape) {
            (true, CursorShape::Block) | (_, CursorShape::Hidden) => {}
            (true, CursorShape::Beam) => {
                window.paint_quad(fill(
                    Bounds::new(b.origin, size(px(1.), b.size.height)),
                    cursor_color,
                ));
            }
            (true, CursorShape::Underline) => {
                let origin = b.origin + gpui_kit::point(px(0.), b.size.height - px(2.));
                window.paint_quad(fill(
                    Bounds::new(origin, size(b.size.width, px(2.))),
                    cursor_color,
                ));
            }
            _ => {
                window.paint_quad(outline(b, cursor_color, BorderStyle::default()));
            }
        }
    }

    for image in frame.freed {
        let _ = window.drop_image(image);
    }
}

/// Paints the box-drawing glyphs as quads that fill their cells, 1 px thick
/// at 100 % (heavy ones twice that).
fn paint_boxes(frame: &Frame, font_size: Pixels, window: &mut Window) {
    let light = (f32::from(font_size) / FONT_SIZE).round().max(1.);
    let (width, height) = (f32::from(frame.cell.width), f32::from(frame.cell.height));
    for &(row, col, c, color) in &frame.boxes {
        let origin = frame.origin
            + gpui_kit::point(
                frame.cell.width * col as f32,
                frame.cell.height * row as f32,
            );
        let bounds = |r: box_drawing::Rect| {
            Bounds::new(
                origin + gpui_kit::point(px(r.x), px(r.y)),
                size(px(r.w), px(r.h)),
            )
        };
        box_drawing::pieces(c, width, height, light, |piece| match piece {
            Piece::Fill(rect) => window.paint_quad(fill(bounds(rect), color)),
            Piece::Arc {
                rect,
                corner,
                thickness,
                radius,
            } => {
                let (t, r, zero) = (px(thickness), px(radius), px(0.));
                let (radii, edges) = match corner {
                    Corner::TopLeft => ((r, zero, zero, zero), (t, zero, zero, t)),
                    Corner::TopRight => ((zero, r, zero, zero), (t, t, zero, zero)),
                    Corner::BottomRight => ((zero, zero, r, zero), (zero, t, t, zero)),
                    Corner::BottomLeft => ((zero, zero, zero, r), (zero, zero, t, t)),
                };
                window.paint_quad(quad(
                    bounds(rect),
                    Corners {
                        top_left: radii.0,
                        top_right: radii.1,
                        bottom_right: radii.2,
                        bottom_left: radii.3,
                    },
                    transparent_black(),
                    Edges {
                        top: edges.0,
                        right: edges.1,
                        bottom: edges.2,
                        left: edges.3,
                    },
                    color,
                    BorderStyle::default(),
                ));
            }
        });
    }
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::shared::diagnostics::render("TerminalView");
        let metrics = self.cell_size(window);
        let cell = metrics.size;
        let font_size = font_size(window);
        let focused = self.focus_handle.is_focused(window);
        let term = self.term.clone();
        let pty = self.pty.clone();
        let relay = self
            .relay
            .as_ref()
            .and_then(|relay| relay.connection.as_ref());
        let relay_resize = relay.map(Rc::downgrade);
        let relay_closing = relay.is_some_and(|connection| connection.closing())
            || self
                .relay
                .as_ref()
                .is_some_and(|shell| shell.ending_detached);
        let relay_detached =
            self.relay.is_some() && relay.is_none() && !self.exited && !relay_closing;
        let menu_entity = cx.entity().downgrade();
        let geometry = self.geometry.clone();
        let images = self.images.clone();
        let pasted = self.pasted.clone();
        let hovered = self.hovered.clone();
        let path_bounds = self.path_bounds.clone();
        let spans = self.spans.clone();
        let pointer = self.pointer.clone();
        let focus_handle = self.focus_handle.clone();
        let entity = cx.entity();

        let grid = canvas(
            move |bounds, _window, _cx| {
                let columns = ((bounds.size.width / cell.width).floor() as usize).max(2);
                let lines = ((bounds.size.height / cell.height).floor() as usize).max(1);
                let mut geometry = geometry.borrow_mut();
                geometry.origin = bounds.origin;
                geometry.cell = cell;
                let mut term = term.lock();
                let mode = term.mode();
                // Mouse reporting turned off or on since the last paint: the
                // cell the old mode's program last heard is stale for the
                // next one, so the first motion after it is reported.
                if geometry.mode.intersects(Mode::MOUSE_MODE) != mode.intersects(Mode::MOUSE_MODE) {
                    geometry.last_mouse_cell = None;
                }
                geometry.mode = mode;
                if geometry.sync(columns, lines, &mut term)
                    && let Some(pty) = &pty
                {
                    let _ = pty.send(Msg::Resize(geometry.window_size()));
                }
                // The offset a move maps its row by, as this paint leaves
                // it: after a resize, which may move the display itself
                // (fewer lines clamp the scrollback), not before it.
                geometry.offset = term.display_offset();
                if let Some(connection) = relay_resize.as_ref().and_then(std::rc::Weak::upgrade) {
                    let size = geometry.window_size();
                    let _ = connection.resize(size.rows, size.cols);
                }
                let mut images = images.borrow_mut();
                // Pasted pictures the budget let go since the last frame, the
                // oldest first: their textures are freed with it.
                let evicted = std::mem::take(&mut images.pasted_evicted);
                let mut pasted = pasted.borrow_mut();
                images
                    .dropped
                    .extend(pasted.drain(..evicted).map(|image| image.image.image));
                let mut frame = build_frame(
                    &mut term,
                    &mut images,
                    &mut PastedPaths::new(&pasted, &mut spans.borrow_mut()),
                    *hovered.borrow(),
                    bounds.origin,
                    metrics,
                    focused,
                );
                // A path that moved under a pointer that didn't is hovered
                // where it is now.
                let moved = *path_bounds.borrow() != frame.path_bounds;
                if moved && let Some(position) = pointer.get() {
                    frame.hovered = hovered_path(&frame.path_bounds, position);
                    *hovered.borrow_mut() = frame.hovered;
                }
                *path_bounds.borrow_mut() = frame.path_bounds.clone();
                frame
            },
            move |bounds, frame, window, cx| {
                // A drag the pane's program holds keeps being reported while
                // the pointer is outside the pane: GPUI delivers a hovered
                // element's moves only while it is hovered, so the window's
                // own listener — this frame's, registered while painting —
                // carries the drag on, and only a drag: the handler drops
                // hover and the pane's own gestures. The pane's bounds gate
                // it, so a move inside them is handled once, by the pane's
                // own hovered handler.
                window.on_mouse_event({
                    let view = entity.clone();
                    let pane = bounds;
                    move |event: &MouseMoveEvent, phase, _, cx| {
                        if phase == DispatchPhase::Bubble && !pane.contains(&event.position) {
                            view.update(cx, |view, cx| view.on_mouse_move_out(event, cx));
                        }
                    }
                });
                // The window's own pointer leave, for the platforms whose
                // leave ends what the program holds (native Wayland, where
                // no release follows it): the pane's handlers can't be
                // there for it, so the window's listener — this frame's,
                // registered while painting — carries it to them.
                window.on_mouse_event({
                    let view = entity.clone();
                    move |event: &MouseExitEvent, phase, _, cx| {
                        if phase == DispatchPhase::Bubble {
                            view.update(cx, |view, cx| view.on_mouse_exited(event, cx));
                        }
                    }
                });
                window.handle_input(&focus_handle, ElementInputHandler::new(bounds, entity), cx);
                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    paint_frame(frame, bounds, font_size, window, cx)
                });
            },
        )
        .size_full();

        let terminal = div()
            .id("terminal")
            .debug_selector(|| "terminal-input".into())
            .key_context(keys::CONTEXT)
            .track_focus(&self.focus_handle)
            .relative()
            .size_full()
            .p(rems(PADDING / 16.))
            .font_family(ui::terminal_mono())
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::complete))
            .on_action(cx.listener(Self::back_tab))
            .on_action(cx.listener(Self::send_keystroke))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::paste))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.drop_paths(paths.paths(), window, cx);
            }))
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::on_mouse_down))
            .on_mouse_down_out(cx.listener(Self::on_mouse_down_out))
            .on_mouse_up(MouseButton::Middle, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Middle, cx.listener(Self::on_mouse_up_out))
            .on_mouse_up(MouseButton::Right, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Right, cx.listener(Self::on_mouse_up_out))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up_out))
            .on_scroll(cx.listener(Self::on_scroll_event))
            .on_hover(cx.listener(Self::on_hover))
            .drag_over::<FileDrag>(|style, _, _, _| style.bg(ui::surface_hover()))
            .on_drop(cx.listener(|this, drag: &FileDrag, window, cx| {
                this.drop_paths(std::slice::from_ref(&drag.path), window, cx);
            }))
            .child(grid)
            .when_some(self.error.clone(), |this, error| {
                this.child(
                    div()
                        .debug_selector(|| "terminal-spawn-error".into())
                        .absolute()
                        .top(rems(PADDING / 16.))
                        .left(rems(PADDING / 16.))
                        .right(rems(PADDING / 16.))
                        .child(
                            ui::well_box()
                                .text_size(rems(12. / 16.))
                                .text_color(ui::danger())
                                .child(error),
                        ),
                )
            })
            .when(self.exited || relay_detached || relay_closing, |this| {
                this.child(
                    div()
                        .absolute()
                        .bottom(rems(PADDING / 16.))
                        .right(rems(PADDING / 16.))
                        .child(ui::chip(
                            language::text(
                                cx,
                                if relay_detached {
                                    "terminal.relay.detached"
                                } else if relay_closing {
                                    "terminal.relay.ending"
                                } else {
                                    "terminal.exited"
                                },
                            ),
                            ui::faint(),
                        )),
                )
            })
            .when(self.double_interrupt.armed().is_some(), |this| {
                // In the interface's font: the terminal's draws ⌃ as ^.
                this.child(
                    div()
                        .absolute()
                        .bottom(rems(PADDING / 16.))
                        .right(rems(PADDING / 16.))
                        .child(ui::close_hint(
                            self.close_hints,
                            ui::close_hint_text(cx).into(),
                            cx.theme().font_family.clone(),
                        )),
                )
            });
        if self.relay.is_some() && !self.exited {
            terminal
                .context_menu(move |menu, _, cx| {
                    let entity = menu_entity.clone();
                    menu.item(
                        PopupMenuItem::new(language::text(cx, "terminal.relay.end"))
                            .disabled(relay_closing)
                            .on_click(move |_, window, cx| {
                                let _ = entity.update(cx, |this, cx| this.end_relay(window, cx));
                            }),
                    )
                })
                .into_any_element()
        } else {
            terminal.into_any_element()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::card::{PastedPaths, PathSpan, PathSpans, path_spans};
    use super::images::{DecodedImage, MAX_IMAGE_SIDE, convert, render_image, within_image_cap};
    use super::paste::as_png;
    use super::{
        BACKSLASH, CellMetrics, DEFAULT_CURSOR, Frame, Geometry, ImageLayer, ImageStore, Listener,
        PastedImage, SCROLLBACK_LINES, apc, build_frame, relay_output, same_advance, windows_argv,
    };
    use crate::features::files::FileDrag;
    use gpui_kit::component::h_flex;
    use gpui_kit::{
        AppContext as _, Bounds, InteractiveElement as _, IntoElement, Modifiers, MouseButton,
        MouseExitEvent, ParentElement as _, Render, StatefulInteractiveElement as _, Styled as _,
        VisualTestContext, Window, div, point, px, size,
    };
    use rio_vt::ansi::CursorShape;
    use rio_vt::ansi::graphics::{KITTY_PLACEHOLDER, UpdateQueues};
    use rio_vt::ansi::kitty_virtual::{encode_placeholder, id_to_rgb};
    use rio_vt::corcovado::channel;
    use rio_vt::crosswords::grid::Scroll;
    use rio_vt::crosswords::pos::Side;
    use rio_vt::crosswords::{Crosswords, CrosswordsSize};
    use rio_vt::event::{RioEvent, WindowId};
    use rio_vt::performer::handler::Processor;

    /// A window showing the terminal `build` makes, and the number of
    /// [`super::TerminalEvent::ShellWrote`] it told so far.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn told_view(
        cx: &mut gpui::TestAppContext,
        build: impl FnOnce(
            &mut gpui_kit::Window,
            &mut gpui_kit::Context<super::TerminalView>,
        ) -> super::TerminalView,
    ) -> (
        gpui_kit::Entity<super::TerminalView>,
        gpui_kit::VisualTestContext,
        std::rc::Rc<std::cell::Cell<usize>>,
        gpui_kit::Subscription,
    ) {
        cx.executor().allow_parking();
        cx.update(gpui_kit::init);
        let (view, cx) = cx.add_window_view(build);
        let mut cx = cx.clone();
        let told = std::rc::Rc::new(std::cell::Cell::new(0));
        let count = told.clone();
        let subscription = cx.update(|_, cx| {
            cx.subscribe(&view, move |_, event, _| {
                if *event == super::TerminalEvent::ShellWrote {
                    count.set(count.get() + 1);
                }
            })
        });
        (view, cx, told, subscription)
    }

    /// The pane's content changed, as it does for each batch the shell writes.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn wake(view: &gpui_kit::Entity<super::TerminalView>, cx: &mut gpui_kit::VisualTestContext) {
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.on_term_event(RioEvent::TerminalDamaged(0), cx)
            })
        });
        cx.run_until_parked();
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn silent_shell() -> (String, Vec<String>) {
        (
            "/bin/sh".to_string(),
            vec!["-c".to_string(), "exec sleep 30".to_string()],
        )
    }

    /// A shell of this computer that writes is told at once; what it
    /// writes within the second after is told once, when the second is up
    /// (on the app's clock); nothing while it writes nothing.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_local_shells_writes_are_told_at_most_once_a_second(cx: &mut gpui::TestAppContext) {
        use std::time::Duration;

        let dir = std::env::temp_dir();
        let (view, mut cx, told, _subscription) = told_view(cx, |window, cx| {
            super::TerminalView::with_shell(dir, silent_shell, window, cx)
        });
        wake(&view, &mut cx);
        assert_eq!(told.get(), 1, "not told at once");
        wake(&view, &mut cx);
        wake(&view, &mut cx);
        cx.executor().advance_clock(Duration::from_millis(999));
        cx.run_until_parked();
        assert_eq!(told.get(), 1, "told again within the second");
        cx.executor().advance_clock(Duration::from_millis(1));
        cx.run_until_parked();
        assert_eq!(told.get(), 2, "the write within the second was lost");
        cx.executor().advance_clock(Duration::from_secs(5));
        cx.run_until_parked();
        assert_eq!(told.get(), 2, "told while it wrote nothing");
    }

    /// A folder dropped from Finder on the pane is typed at the prompt,
    /// escaped for the shell, as Ghostty does.
    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn a_folder_dropped_on_the_pane_types_its_escaped_path(cx: &mut gpui::TestAppContext) {
        use std::time::{Duration, Instant};

        use gpui_kit::{ExternalPaths, FileDropEvent};
        use rio_vt::crosswords::pos::{Column, Line, Pos};

        // `cat` keeps the line unsent, so the terminal's echo is all it shows.
        let shell = || {
            (
                "/bin/sh".to_string(),
                vec!["-c".to_string(), "exec cat".to_string()],
            )
        };
        let (view, mut cx, _, _subscription) = told_view(cx, |window, cx| {
            super::TerminalView::with_shell(std::env::temp_dir(), shell, window, cx)
        });
        cx.run_until_parked();
        let pane = cx
            .debug_bounds("terminal-input")
            .expect("the pane is drawn");
        let folder = std::path::PathBuf::from("/tmp/My Folder (1)");
        cx.simulate_event(FileDropEvent::Entered {
            position: pane.center(),
            paths: ExternalPaths(vec![folder].into()),
        });
        cx.simulate_event(FileDropEvent::Submit {
            position: pane.center(),
        });

        // The screen's text drops trailing blanks; the space after the path
        // is covered in `gentle_core::terminal_drop`.
        let typed = r"/tmp/My\ Folder\ \(1\)";
        let deadline = Instant::now() + Duration::from_secs(5);
        let screen = loop {
            cx.run_until_parked();
            let screen = cx.update(|_, cx| {
                let term = view.read(cx).term.clone();
                let term = term.lock();
                let end = Pos::new(
                    Line(term.screen_lines() as i32 - 1),
                    Column(term.columns() - 1),
                );
                term.bounds_to_string(Pos::new(Line(0), Column(0)), end)
            });
            if screen.contains(typed) || Instant::now() > deadline {
                break screen;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        assert!(
            screen.contains(typed),
            "not typed at the prompt: {screen:?}"
        );
    }

    /// Pasting an image into a remote (relay) pane does nothing: it writes
    /// no local temp file, sends no local path over the relay, and tells the
    /// user why with a short notice.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn pasting_an_image_on_a_remote_pane_is_skipped(cx: &mut gpui::TestAppContext) {
        use std::io::Read as _;
        use std::net::{TcpListener, TcpStream};
        use std::time::{Duration, Instant};

        use gpui_kit::component::WindowExt as _;
        use gpui_kit::{
            AppContext as _, ClipboardEntry, ClipboardItem, Focusable as _, Image, ImageFormat,
        };
        use pi_rpc::remote::{Connection, Stream};

        cx.executor().allow_parking();
        cx.update(gpui_kit::init);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let desktop = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut peer, _) = listener.accept().unwrap();
        peer.set_nonblocking(true).unwrap();
        let connection = Connection::plain(Stream::Tcp(desktop), "relay".into()).unwrap();
        let mut built = None;
        let (_root, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| {
                let terminal =
                    crate::features::remote::RelayTerminal::for_test(connection, "shell");
                super::TerminalView::new_remote("box".into(), "box".into(), terminal, window, cx)
            });
            built = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        });
        let view = built.expect("the terminal was built");
        cx.update(|window, cx| {
            window.activate_window();
            view.focus_handle(cx).focus(window, cx);
            cx.write_to_clipboard(ClipboardItem {
                entries: vec![ClipboardEntry::Image(Image::from_bytes(
                    ImageFormat::Png,
                    png_bytes(2),
                ))],
            });
            window.dispatch_action(Box::new(super::keys::Paste), cx);
        });
        let deadline = Instant::now() + Duration::from_millis(300);
        let mut received = Vec::new();
        let mut buf = [0u8; 256];
        while Instant::now() < deadline {
            cx.run_until_parked();
            while let Ok(n) = peer.read(&mut buf) {
                if n == 0 {
                    break;
                }
                received.extend_from_slice(&buf[..n]);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let (temp_count, pasted_count) = view.read_with(cx, |view, _| {
            (view.temp_images.0.len(), view.pasted.borrow().len())
        });
        assert_eq!(temp_count, 0, "remote paste must not create temp PNGs");
        assert_eq!(
            pasted_count, 0,
            "remote paste must not record pasted images"
        );
        let sent = String::from_utf8_lossy(&received);
        assert!(
            !sent.contains("terminal_input") && !sent.contains("gentle-shell-image"),
            "remote paste must not send local paths over the relay: {sent:?}"
        );
        let notices = cx.update(|window, cx| window.notifications(cx).len());
        assert_eq!(
            notices, 1,
            "remote image paste must show a short notice explaining why it was skipped"
        );
    }

    /// An image-only paste on a remote (relay) pane is refused before ⌘V is
    /// handed to a full-screen program as Ctrl+V: nothing reaches the relay,
    /// no PNG is written, and a short notice tells the user why.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn pasting_an_image_on_a_remote_pane_in_a_full_screen_program_is_skipped(
        cx: &mut gpui::TestAppContext,
    ) {
        use std::io::{Read as _, Write as _};
        use std::net::{TcpListener, TcpStream};
        use std::time::{Duration, Instant};

        use base64::Engine as _;
        use gpui_kit::component::WindowExt as _;
        use gpui_kit::{
            AppContext as _, ClipboardEntry, ClipboardItem, Focusable as _, Image, ImageFormat,
        };
        use pi_rpc::remote::{Connection, Stream};

        cx.executor().allow_parking();
        cx.update(gpui_kit::init);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let desktop = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut peer, _) = listener.accept().unwrap();
        peer.set_nonblocking(true).unwrap();
        let connection = Connection::plain(Stream::Tcp(desktop), "relay".into()).unwrap();
        let mut built = None;
        let (_root, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| {
                let terminal =
                    crate::features::remote::RelayTerminal::for_test(connection, "shell");
                super::TerminalView::new_remote("box".into(), "box".into(), terminal, window, cx)
            });
            built = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        });
        let view = built.expect("the terminal was built");
        // The remote program takes the alternate screen.
        let alt_screen = base64::engine::general_purpose::STANDARD.encode(b"\x1b[?1049h");
        writeln!(
            peer,
            "{}",
            serde_json::json!({
                "type": "terminal_output", "terminal": "shell", "data": alt_screen
            })
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            cx.run_until_parked();
            if view.read_with(cx, |view, _| view.modes().contains(super::Mode::ALT_SCREEN)) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the remote program never took the alternate screen"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        let before = view.read_with(cx, |view, _| view.temp_images.0.len());
        cx.update(|window, cx| {
            window.activate_window();
            view.focus_handle(cx).focus(window, cx);
            cx.write_to_clipboard(ClipboardItem {
                entries: vec![ClipboardEntry::Image(Image::from_bytes(
                    ImageFormat::Png,
                    png_bytes(2),
                ))],
            });
            window.dispatch_action(Box::new(super::keys::Paste), cx);
        });
        let deadline = Instant::now() + Duration::from_millis(300);
        let mut received = Vec::new();
        let mut buf = [0u8; 256];
        while Instant::now() < deadline {
            cx.run_until_parked();
            while let Ok(n) = peer.read(&mut buf) {
                if n == 0 {
                    break;
                }
                received.extend_from_slice(&buf[..n]);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let sent = String::from_utf8_lossy(&received);
        assert!(
            !sent.contains("terminal_input") && !sent.contains("gentle-shell-image"),
            "a relay pane must not forward Ctrl+V or a local path for an image: {sent:?}"
        );
        assert_eq!(
            view.read_with(cx, |view, _| view.temp_images.0.len()),
            before,
            "a refused image paste writes no PNG"
        );
        let notices = cx.update(|window, cx| window.notifications(cx).len());
        assert_eq!(
            notices, 1,
            "a refused image paste must show a short notice explaining why"
        );
    }

    /// Dropping Finder files (`ExternalPaths`) on a remote (relay) pane is
    /// skipped so local host paths are never typed into another machine's
    /// shell, and a short notice tells the user why.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_finder_drop_on_a_remote_pane_is_skipped_with_a_notice(cx: &mut gpui::TestAppContext) {
        use std::io::Read as _;
        use std::net::{TcpListener, TcpStream};
        use std::time::{Duration, Instant};

        use gpui_kit::component::WindowExt as _;
        use gpui_kit::{AppContext as _, ExternalPaths, FileDropEvent};
        use pi_rpc::remote::{Connection, Stream};

        cx.executor().allow_parking();
        cx.update(gpui_kit::init);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let desktop = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut peer, _) = listener.accept().unwrap();
        peer.set_nonblocking(true).unwrap();
        let connection = Connection::plain(Stream::Tcp(desktop), "relay".into()).unwrap();
        let (_root, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| {
                let terminal =
                    crate::features::remote::RelayTerminal::for_test(connection, "shell");
                super::TerminalView::new_remote("box".into(), "box".into(), terminal, window, cx)
            });
            gpui_kit::base::Root::new(view, window, cx)
        });
        cx.run_until_parked();
        let pane = cx
            .debug_bounds("terminal-input")
            .expect("the pane is drawn");
        let local_file = std::path::PathBuf::from("/tmp/My Local File.txt");
        cx.simulate_event(FileDropEvent::Entered {
            position: pane.center(),
            paths: ExternalPaths(vec![local_file].into()),
        });
        cx.simulate_event(FileDropEvent::Submit {
            position: pane.center(),
        });

        let deadline = Instant::now() + Duration::from_millis(300);
        let mut received = Vec::new();
        let mut buf = [0u8; 256];
        while Instant::now() < deadline {
            cx.run_until_parked();
            while let Ok(n) = peer.read(&mut buf) {
                if n == 0 {
                    break;
                }
                received.extend_from_slice(&buf[..n]);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let sent = String::from_utf8_lossy(&received);
        assert!(
            !sent.contains("terminal_input") && !sent.contains("My Local File"),
            "relay Finder drop must not send local host paths over the relay: {sent:?}"
        );
        let notices = cx.update(|window, cx| window.notifications(cx).len());
        assert_eq!(
            notices, 1,
            "relay Finder drop must show a short notice explaining why it was skipped"
        );
    }

    /// Finder drops (`ExternalPaths`) on a WSL backend pane translate host
    /// paths through `backend::there` before escaping them for the shell.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_finder_drop_on_a_wsl_backend_pane_translates_the_path(cx: &mut gpui::TestAppContext) {
        use std::time::{Duration, Instant};

        use gpui_kit::{ExternalPaths, FileDropEvent};
        use rio_vt::crosswords::pos::{Column, Line, Pos};

        let (view, mut cx, _, _subscription) = told_view(cx, |window, cx| {
            let argv = vec!["/bin/sh".into(), "-c".into(), "exec cat".into()];
            let launch = super::Launch::Pty(std::env::temp_dir(), Some(argv), super::login_shell);
            super::TerminalView::build(launch, window, cx)
        });
        view.update(&mut cx, |view, _| {
            view.cwd = Some(std::path::PathBuf::from(r"\\wsl.localhost\Ubuntu\home\me"));
        });
        cx.run_until_parked();
        let pane = cx
            .debug_bounds("terminal-input")
            .expect("the pane is drawn");
        let host_file = std::path::PathBuf::from(r"C:\Users\me\My Report.pdf");
        cx.simulate_event(FileDropEvent::Entered {
            position: pane.center(),
            paths: ExternalPaths(vec![host_file].into()),
        });
        cx.simulate_event(FileDropEvent::Submit {
            position: pane.center(),
        });

        let typed = r"/mnt/c/Users/me/My\ Report.pdf";
        let deadline = Instant::now() + Duration::from_secs(5);
        let screen = loop {
            cx.run_until_parked();
            let screen = cx.update(|_, cx| {
                let term = view.read(cx).term.clone();
                let term = term.lock();
                let end = Pos::new(
                    Line(term.screen_lines() as i32 - 1),
                    Column(term.columns() - 1),
                );
                term.bounds_to_string(Pos::new(Line(0), Column(0)), end)
            });
            if screen.contains(typed) || Instant::now() > deadline {
                break screen;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        assert!(
            screen.contains(typed),
            "WSL backend path not translated: {screen:?}"
        );
    }

    /// The hitbox of a pasted image follows the text the pane typed: the
    /// path quoted for the shell (the temp folder may have a space), not the
    /// raw path, which is nowhere on the screen.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn the_hitbox_of_a_pasted_image_matches_its_quoted_path(cx: &mut gpui::TestAppContext) {
        use std::time::{Duration, Instant};

        use rio_vt::crosswords::pos::{Column, Line, Pos};

        // `cat` keeps the line unsent, so the terminal's echo is all it shows.
        let shell = || {
            (
                "/bin/sh".to_string(),
                vec!["-c".to_string(), "exec cat".to_string()],
            )
        };
        let (view, mut cx, _, _subscription) = told_view(cx, |window, cx| {
            super::TerminalView::with_shell(std::env::temp_dir(), shell, window, cx)
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.images_saved(
                    saved_image("/tmp/with space/gentle-shell-image-1.png"),
                    window,
                    cx,
                )
            })
        });
        let raw = "/tmp/with space/gentle-shell-image-1.png";
        let quoted = "'/tmp/with space/gentle-shell-image-1.png'";
        let deadline = Instant::now() + Duration::from_secs(5);
        let screen = loop {
            cx.run_until_parked();
            let screen = cx.update(|_, cx| {
                let term = view.read(cx).term.clone();
                let term = term.lock();
                let end = Pos::new(
                    Line(term.screen_lines() as i32 - 1),
                    Column(term.columns() - 1),
                );
                term.bounds_to_string(Pos::new(Line(0), Column(0)), end)
            });
            if screen.contains(quoted) || Instant::now() > deadline {
                break screen;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        assert!(
            screen.contains(quoted),
            "the quoted path was not typed: {screen:?}"
        );
        let widths = view.read_with(&cx, |view, _| {
            let width_of = |pasted: &[PastedImage]| {
                build_frame(
                    &mut view.term.lock(),
                    &mut ImageStore::default(),
                    &mut PastedPaths::new(pasted, &mut PathSpans::default()),
                    None,
                    point(px(0.), px(0.)),
                    cell(true),
                    true,
                )
                .path_bounds
                .first()
                .map(|(bounds, _)| bounds.size.width)
            };
            (width_of(&view.pasted.borrow()), width_of(&[pasted(raw)]))
        });
        let cell_width = cell(true).size.width;
        assert_eq!(
            widths.0,
            Some(cell_width * quoted.chars().count() as f32),
            "the hitbox runs over the quoted path, quotes included"
        );
        assert_eq!(
            widths.1,
            Some(cell_width * raw.chars().count() as f32),
            "the raw path's hitbox would stop short of what was typed"
        );
    }

    /// A pasted image that could not be saved tells the user with a short
    /// notice, types nothing and keeps no image.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_pasted_image_that_could_not_be_saved_tells_the_user(cx: &mut gpui::TestAppContext) {
        use gpui_kit::component::WindowExt as _;

        let shell = || {
            (
                "/bin/sh".to_string(),
                vec!["-c".to_string(), "exec cat".to_string()],
            )
        };
        cx.executor().allow_parking();
        cx.update(gpui_kit::init);
        let mut built = None;
        let (_root, cx) = cx.add_window_view(|window, cx| {
            let view = cx
                .new(|cx| super::TerminalView::with_shell(std::env::temp_dir(), shell, window, cx));
            built = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        });
        let view = built.expect("the terminal was built");
        cx.run_until_parked();
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.images_saved(
                    super::SavedImages {
                        saved: Vec::new(),
                        failed: 1,
                    },
                    window,
                    cx,
                )
            })
        });
        let (kept, pasted) = view.read_with(cx, |view, _| {
            (view.temp_images.0.len(), view.pasted.borrow().len())
        });
        assert_eq!((kept, pasted), (0, 0), "a failed save keeps nothing");
        assert_eq!(
            cx.update(|window, cx| window.notifications(cx).len()),
            1,
            "a failed save must show a short notice"
        );
        let screen = view.read_with(cx, |view, _| {
            let term = view.term.lock();
            let end = rio_vt::crosswords::pos::Pos::new(
                rio_vt::crosswords::pos::Line(term.screen_lines() as i32 - 1),
                rio_vt::crosswords::pos::Column(term.columns() - 1),
            );
            term.bounds_to_string(
                rio_vt::crosswords::pos::Pos::new(
                    rio_vt::crosswords::pos::Line(0),
                    rio_vt::crosswords::pos::Column(0),
                ),
                end,
            )
        });
        assert!(
            !screen.contains("gentle-shell-image"),
            "a failed save types no path: {screen:?}"
        );
    }

    /// A paste's save that kept one image, a 2 x 2 picture at `path`.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn saved_image(path: &str) -> super::SavedImages {
        super::SavedImages {
            saved: vec![super::paste::SavedImage {
                path: super::paste::TempPng(path.into()),
                image: DecodedImage {
                    image: render_image(2, 2, &[0; 16]).unwrap(),
                    width: 2,
                    height: 2,
                },
            }],
            failed: 0,
        }
    }

    /// The pasted pictures are bounded to the newest: a pane pasted more
    /// images than it keeps drops the first from its list.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn the_pasted_pictures_are_bounded_to_the_newest(cx: &mut gpui::TestAppContext) {
        let shell = || {
            (
                "/bin/sh".to_string(),
                vec!["-c".to_string(), "exec cat".to_string()],
            )
        };
        let (view, mut cx, _, _subscription) = told_view(cx, |window, cx| {
            super::TerminalView::with_shell(std::env::temp_dir(), shell, window, cx)
        });
        cx.run_until_parked();
        let total = super::paste::MAX_PASTED_IMAGES + 5;
        for n in 0..total {
            let saved = saved_image(&format!("/tmp/gentle-shell-image-{n}.png"));
            cx.update(|window, cx| {
                view.update(cx, |view, cx| view.images_saved(saved, window, cx))
            });
        }
        let paths: Vec<String> = view.read_with(&cx, |view, _| {
            view.pasted
                .borrow()
                .iter()
                .map(|image| image.path.clone())
                .collect()
        });
        let newest: Vec<String> = (total - super::paste::MAX_PASTED_IMAGES..total)
            .map(|n| format!("/tmp/gentle-shell-image-{n}.png"))
            .collect();
        assert_eq!(paths, newest, "only the newest pictures stay");
    }

    /// A pasted picture is converted off the UI thread, with its save: the
    /// pane keeps nothing of it until the background task ran.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_pasted_picture_is_kept_once_the_background_save_ran(cx: &mut gpui::TestAppContext) {
        let shell = || {
            (
                "/bin/sh".to_string(),
                vec!["-c".to_string(), "exec cat".to_string()],
            )
        };
        let (view, mut cx, _, _subscription) = told_view(cx, |window, cx| {
            super::TerminalView::with_shell(std::env::temp_dir(), shell, window, cx)
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.paste_images(vec![png_bytes(2)], window, cx)
            })
        });
        let kept = view.read_with(&cx, |view, _| {
            (view.pasted.borrow().len(), view.temp_images.0.len())
        });
        assert_eq!(kept, (0, 0), "saved and converted on the UI thread");
        cx.run_until_parked();
        let kept = view.read_with(&cx, |view, _| {
            (view.pasted.borrow().len(), view.temp_images.0.len())
        });
        assert_eq!(kept, (1, 1), "kept once the background task ran");
    }

    /// The hover follows the paths when they move under a pointer that
    /// didn't: the shell's output scrolls the path off the pane, and none is
    /// hovered any more.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn the_hover_follows_a_path_that_moved_under_a_still_pointer(cx: &mut gpui::TestAppContext) {
        use std::time::{Duration, Instant};

        let shell = || {
            (
                "/bin/sh".to_string(),
                vec!["-c".to_string(), "exec cat".to_string()],
            )
        };
        let (view, mut cx, _, _subscription) = told_view(cx, |window, cx| {
            super::TerminalView::with_shell(std::env::temp_dir(), shell, window, cx)
        });
        cx.run_until_parked();
        let saved = saved_image("/tmp/gentle-shell-image-1.png");
        cx.update(|window, cx| view.update(cx, |view, cx| view.images_saved(saved, window, cx)));
        let on_screen = |cx: &gpui::VisualTestContext| {
            view.read_with(cx, |view, _| !view.path_bounds.borrow().is_empty())
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        while !on_screen(&cx) && Instant::now() < deadline {
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(on_screen(&cx), "the path never reached the pane");
        let over = view.read_with(&cx, |view, _| view.path_bounds.borrow()[0].0.center());
        cx.simulate_mouse_move(over, None, gpui_kit::Modifiers::none());
        cx.run_until_parked();
        assert!(
            view.read_with(&cx, |view, _| view.hovered.borrow().is_some()),
            "the pointer rests on the path"
        );
        // A line for each of the pane's rows, and two more: `cat` writes
        // each back, and the path's line scrolls off the top.
        let lines = view.read_with(&cx, |view, _| view.term.lock().screen_lines());
        for _ in 0..lines + 2 {
            cx.update(|_, cx| view.update(cx, |view, cx| view.shell_key(b"\n", cx)));
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while on_screen(&cx) && Instant::now() < deadline {
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!on_screen(&cx), "the path never scrolled off");
        assert!(
            view.read_with(&cx, |view, _| view.hovered.borrow().is_none()),
            "a path that moved out from under the pointer is still hovered"
        );
    }

    /// A pane over cat, which writes each key back and shows no prompt,
    /// so a line is where the test put it.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn cat_view(
        cx: &mut gpui::TestAppContext,
    ) -> (
        gpui_kit::Entity<super::TerminalView>,
        gpui_kit::VisualTestContext,
        std::rc::Rc<std::cell::Cell<usize>>,
        gpui_kit::Subscription,
    ) {
        told_view(cx, |window, cx| {
            super::TerminalView::with_shell(
                std::env::temp_dir(),
                || {
                    (
                        "/bin/sh".to_string(),
                        vec!["-c".to_string(), "exec cat".to_string()],
                    )
                },
                window,
                cx,
            )
        })
    }

    /// Runs frames until ready says so, for up to five seconds; whether it
    /// got there. The test clock moves a stream frame each time: output
    /// that came within one of the last repaint waits for a timer, which
    /// only the test clock fires.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn wait_until(
        cx: &mut gpui::VisualTestContext,
        ready: impl Fn(&gpui::VisualTestContext) -> bool,
    ) -> bool {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !ready(cx) && std::time::Instant::now() < deadline {
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(33));
            cx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        ready(cx)
    }

    /// A picture a pane lets go of over its bound has its texture freed as
    /// the engine's dropped images are: it is on the list the next repaint
    /// frees, and not among the kept ones; every PNG stays for the shell.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_picture_over_the_bound_has_its_texture_freed(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, _, _subscription) = cat_view(cx);
        cx.run_until_parked();
        let bound = super::paste::MAX_PASTED_IMAGES;
        let mut textures = Vec::new();
        for n in 0..bound + 5 {
            let saved = saved_image(&format!("/tmp/gentle-shell-image-{n}.png"));
            textures.push(saved.saved[0].image.image.clone());
            let freed = cx.update(|window, cx| {
                view.update(cx, |view, cx| {
                    view.images_saved(saved, window, cx);
                    // Read before any frame is built, as the next repaint does.
                    view.images.borrow().dropped.clone()
                })
            });
            let gone = n >= bound;
            assert_eq!(
                freed.len(),
                usize::from(gone),
                "picture {n}: only it goes, and only once the bound is past"
            );
            if gone {
                assert!(
                    freed
                        .iter()
                        .any(|image| std::sync::Arc::ptr_eq(image, &textures[n - bound])),
                    "picture {}: the oldest picture's texture is the one to free",
                    n - bound
                );
            }
        }
        let (kept, pngs) = view.read_with(&cx, |view, _| {
            let kept: Vec<_> = view
                .pasted
                .borrow()
                .iter()
                .map(|image| image.image.image.clone())
                .collect();
            (kept, view.temp_images.0.len())
        });
        assert_eq!(pngs, bound + 5, "every PNG stays for the shell");
        assert_eq!(kept, textures[5..], "only the newest pictures are kept");
    }

    /// An engine image's arrival can let the oldest pasted picture go, and
    /// that eviction is pending until a frame. A save in between counts
    /// only the pictures that remain: the count stays full, the picture
    /// the engine let go of is the only one to go, and the new one stays.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_save_after_an_engine_eviction_keeps_the_count_full(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, _, _subscription) = cat_view(cx);
        cx.run_until_parked();
        let bound = super::paste::MAX_PASTED_IMAGES;
        let mut textures = Vec::new();
        for n in 0..bound {
            let saved = saved_image(&format!("/tmp/gentle-shell-image-full-{n}.png"));
            textures.push(saved.saved[0].image.image.clone());
            cx.update(|window, cx| {
                view.update(cx, |view, cx| view.images_saved(saved, window, cx))
            });
        }
        let (kept, freed, newest) = cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                // What `ImageStore::keep` leaves when the budget makes the
                // oldest pasted picture go: its eviction waits for the next
                // frame.
                view.images.borrow_mut().pasted_evicted = 1;
                let saved = saved_image("/tmp/gentle-shell-image-new.png");
                let newest = saved.saved[0].image.image.clone();
                view.images_saved(saved, window, cx);
                let kept: Vec<_> = view
                    .pasted
                    .borrow()
                    .iter()
                    .map(|image| image.image.image.clone())
                    .collect();
                let freed = view.images.borrow().dropped.clone();
                (kept, freed, newest)
            })
        });
        assert_eq!(kept.len(), bound, "the count stays full");
        assert_eq!(kept.last(), Some(&newest), "the new picture stays");
        assert_eq!(
            kept[..bound - 1],
            textures[1..],
            "only the picture the engine let go of is gone"
        );
        assert!(
            freed
                .iter()
                .all(|image| std::sync::Arc::ptr_eq(image, &textures[0])),
            "only its texture is freed"
        );
    }

    /// Where the frames paint the path of the pasted image image, once it
    /// is there.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn wait_for_path(
        view: &gpui_kit::Entity<super::TerminalView>,
        cx: &mut gpui::VisualTestContext,
        image: usize,
    ) -> gpui_kit::Bounds<gpui_kit::Pixels> {
        cx.run_until_parked();
        let shown = wait_until(cx, |cx| path_of(view, cx, image).is_some());
        assert!(shown, "the path of image {image} never reached the pane");
        path_of(view, cx, image).unwrap()
    }

    /// Where the frames paint the path of the pasted image image, if they
    /// do.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn path_of(
        view: &gpui_kit::Entity<super::TerminalView>,
        cx: &gpui::VisualTestContext,
        image: usize,
    ) -> Option<gpui_kit::Bounds<gpui_kit::Pixels>> {
        view.read_with(cx, |view, _| {
            view.path_bounds
                .borrow()
                .iter()
                .find(|(_, of)| *of == image)
                .map(|(bounds, _)| *bounds)
        })
    }

    /// Whether a pasted path is under the pointer.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn hovered(view: &gpui_kit::Entity<super::TerminalView>, cx: &gpui::VisualTestContext) -> bool {
        view.read_with(cx, |view, _| view.hovered.borrow().is_some())
    }

    /// Types `bytes` at the shell and lets the frames that follow settle.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn type_in(
        view: &gpui_kit::Entity<super::TerminalView>,
        cx: &mut gpui::VisualTestContext,
        bytes: &[u8],
    ) {
        cx.update(|_, cx| view.update(cx, |view, cx| view.shell_key(bytes, cx)));
        cx.run_until_parked();
    }

    /// Moves the screen `rows` lines down, the cursor to the line's start,
    /// as output would, without the shell: `cat` writes each typed line
    /// back at its own pace, which would scroll the screen after the test
    /// measured it.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn feed_rows(
        view: &gpui_kit::Entity<super::TerminalView>,
        cx: &mut gpui::VisualTestContext,
        rows: usize,
    ) {
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                Processor::default()
                    .advance(&mut *view.term.lock(), "\r\n".repeat(rows).as_bytes());
                cx.notify();
            })
        });
        cx.run_until_parked();
    }

    /// The pointer's place follows a selection drag: dragged from a path to
    /// an empty place, a path that appears later is looked for where the
    /// drag ended, not where it began.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn the_pointer_follows_a_selection_drag(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, _, _subscription) = cat_view(cx);
        cx.run_until_parked();
        let first = "/tmp/gentle-shell-image-1.png";
        let second = "/tmp/gentle-shell-image-2.png";
        cx.update(|_, cx| {
            view.update(cx, |view, _| {
                view.pasted
                    .borrow_mut()
                    .extend([pasted(first), pasted(second)]);
            })
        });
        // The first path on the last row, with room to its right.
        let lines = view.read_with(&cx, |view, _| view.term.lock().screen_lines());
        feed_rows(&view, &mut cx, lines + 2);
        type_in(&view, &mut cx, first.as_bytes());
        let first_path = wait_for_path(&view, &mut cx, 0);
        let (columns, cell) = view.read_with(&cx, |view, _| {
            let geometry = view.geometry.borrow();
            (geometry.columns, geometry.cell)
        });
        assert!(
            columns > 80,
            "room for both paths on one row: {columns} columns"
        );
        let from = first_path.center();
        // The middle of the gap the second path is typed after.
        let to = gpui_kit::point(
            first_path.origin.x
                + first_path.size.width
                + cell.width * (first.len() as f32 + 2.) / 2.,
            from.y,
        );
        cx.simulate_mouse_move(from, None, gpui_kit::Modifiers::none());
        cx.run_until_parked();
        assert!(hovered(&view, &cx), "the pointer rests on the path");
        cx.simulate_mouse_down(
            from,
            gpui_kit::MouseButton::Left,
            gpui_kit::Modifiers::none(),
        );
        cx.simulate_mouse_move(
            to,
            Some(gpui_kit::MouseButton::Left),
            gpui_kit::Modifiers::none(),
        );
        cx.run_until_parked();
        cx.simulate_mouse_up(to, gpui_kit::MouseButton::Left, gpui_kit::Modifiers::none());
        cx.run_until_parked();
        // The second path is typed after the first, on the same row: the
        // paths moved, and none is where the drag ended.
        let spaces = vec![b' '; first.len() + 2];
        type_in(
            &view,
            &mut cx,
            &[spaces.as_slice(), second.as_bytes()].concat(),
        );
        let second_path = wait_for_path(&view, &mut cx, 1);
        assert!(
            second_path.origin.x > to.x,
            "the second path starts right of where the drag ended: {second_path:?} vs {to:?}"
        );
        assert!(
            !hovered(&view, &cx),
            "the drag ended over an empty place: no path is under the pointer"
        );
    }

    /// The pointer leaving the pane forgets where it was, whether or not a
    /// path was hovered: one that moves under that place later shows no
    /// preview.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_pointer_that_left_with_nothing_hovered_is_forgotten(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, _, _subscription) = cat_view(cx);
        cx.run_until_parked();
        let path = "/tmp/gentle-shell-image-1.png";
        let saved = |path: &str| saved_image(path);
        cx.update(|window, cx| {
            view.update(cx, |view, cx| view.images_saved(saved(path), window, cx))
        });
        // The path scrolls off the top: the pointer rests on the last
        // row, where nothing is.
        let first = wait_for_path(&view, &mut cx, 0);
        let lines = view.read_with(&cx, |view, _| view.term.lock().screen_lines());
        feed_rows(&view, &mut cx, lines + 2);
        assert!(wait_until(&mut cx, |cx| path_of(&view, cx, 0).is_none()));
        let last_row = gpui_kit::point(
            first.origin.x + px(1.),
            first.origin.y + first.size.height * (lines as f32 - 0.5),
        );
        cx.simulate_mouse_move(last_row, None, gpui_kit::Modifiers::none());
        cx.run_until_parked();
        assert!(!hovered(&view, &cx), "nothing is under the pointer");
        cx.update(|window, cx| view.update(cx, |view, cx| view.on_hover(&false, window, cx)));
        cx.run_until_parked();
        // Pasted again, the path is typed on that last row.
        cx.update(|window, cx| {
            view.update(cx, |view, cx| view.images_saved(saved(path), window, cx))
        });
        assert!(
            wait_for_path(&view, &mut cx, 0).contains(&last_row),
            "the path never reached the row the pointer had rested on"
        );
        assert!(
            !hovered(&view, &cx),
            "the pointer left the pane: its old place shows no preview"
        );
    }

    /// An image the engine decoded is converted off the UI thread: the
    /// store takes it only once the background task ran, never while the
    /// pane handled the engine's update.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn an_image_the_engine_decoded_is_converted_off_the_ui_thread(cx: &mut gpui::TestAppContext) {
        let (_term, events) = term_with_events(&kitty_image(7, 2, 2));
        let queues = loop {
            match events.try_recv() {
                Ok(RioEvent::UpdateGraphics { queues, .. }) => break queues,
                Ok(_) => continue,
                Err(_) => panic!("the engine reported no image"),
            }
        };
        let (view, mut cx, _, _subscription) = told_view(cx, |window, cx| {
            super::TerminalView::with_shell(std::env::temp_dir(), silent_shell, window, cx)
        });
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.on_term_event(
                    RioEvent::UpdateGraphics {
                        route_id: 0,
                        queues,
                    },
                    cx,
                )
            })
        });
        let before = view.read_with(&cx, |view, _| view.images.borrow().images.len());
        assert_eq!(before, 0, "converted on the UI thread");
        cx.run_until_parked();
        let after = view.read_with(&cx, |view, _| view.images.borrow().images.len());
        assert_eq!(after, 1, "converted once the background task ran");
    }

    /// A pasted image saved for a WSL backend pane translates its path for
    /// the shell and hover card while keeping the host path for cleanup.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_pasted_image_on_a_wsl_backend_pane_translates_its_path_and_keeps_host_cleanup(
        cx: &mut gpui::TestAppContext,
    ) {
        use std::time::{Duration, Instant};

        use rio_vt::crosswords::pos::{Column, Line, Pos};

        let (view, mut cx, _, _subscription) = told_view(cx, |window, cx| {
            let argv = vec!["/bin/sh".into(), "-c".into(), "exec cat".into()];
            let launch = super::Launch::Pty(std::env::temp_dir(), Some(argv), super::login_shell);
            super::TerminalView::build(launch, window, cx)
        });
        let host_path = r"C:\Temp\gentle-shell-image-1.png";
        let wsl_path = "/mnt/c/Temp/gentle-shell-image-1.png";
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.cwd = Some(std::path::PathBuf::from(r"\\wsl.localhost\Ubuntu\home\me"));
                view.images_saved(saved_image(host_path), window, cx)
            })
        });
        let (tracked, hovered) = view.read_with(&cx, |view, _| {
            (
                view.temp_images
                    .0
                    .iter()
                    .map(|png| png.0.clone())
                    .collect::<Vec<_>>(),
                view.pasted
                    .borrow()
                    .iter()
                    .map(|img| img.path.clone())
                    .collect::<Vec<_>>(),
            )
        });
        assert_eq!(tracked, vec![std::path::PathBuf::from(host_path)]);
        assert_eq!(hovered, vec![wsl_path.to_string()]);

        let deadline = Instant::now() + Duration::from_secs(5);
        let screen = loop {
            cx.run_until_parked();
            let screen = cx.update(|_, cx| {
                let term = view.read(cx).term.clone();
                let term = term.lock();
                let end = Pos::new(
                    Line(term.screen_lines() as i32 - 1),
                    Column(term.columns() - 1),
                );
                term.bounds_to_string(Pos::new(Line(0), Column(0)), end)
            });
            if screen.contains(wsl_path) || Instant::now() > deadline {
                break screen;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        assert!(
            screen.contains(wsl_path),
            "WSL pasted image path not typed: {screen:?}"
        );
    }

    /// A program that owns the mouse doesn't own the pane's own pasted-image
    /// cards: the hovered path updates on every move in mouse mode too, so
    /// the card shows over the path and clears once the pointer leaves it —
    /// as it does when no program asked for the mouse.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_pasted_paths_card_shows_and_clears_while_the_program_owns_the_mouse(
        cx: &mut gpui::TestAppContext,
    ) {
        use std::time::{Duration, Instant};

        use rio_vt::crosswords::pos::{Column, Line, Pos};

        // A directory the test owns, so the pane's cleanup of its temp
        // images can only ever delete what the test itself put there.
        let dir = std::env::temp_dir().join(format!(
            "gs-hover-card-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        // A pasted image's path, typed at the prompt and recorded for its
        // card.
        let file = dir.join("gentle-shell-image-77.png");
        std::fs::write(&file, b"").unwrap();
        let path = file.to_str().unwrap().to_string();
        let (view, mut cx, _, _subscription) = told_view(cx, |window, cx| {
            // `printf` turns all-motion mouse reporting on before `cat`
            // keeps the line unsent, so the terminal's echo is all it
            // shows.
            let argv = vec![
                "/bin/sh".into(),
                "-c".into(),
                "printf '\\033[?1003h'; exec cat".into(),
            ];
            let launch = super::Launch::Pty(std::env::temp_dir(), Some(argv), super::login_shell);
            super::TerminalView::build(launch, window, cx)
        });
        pane_holds(
            &view,
            &cx,
            "the program never turned mouse reporting on",
            mouse_reporting,
        );
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.images_saved(saved_image(&path), window, cx)
            })
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        let screen = loop {
            cx.run_until_parked();
            let screen = cx.update(|_, cx| {
                let term = view.read(cx).term.clone();
                let term = term.lock();
                let end = Pos::new(
                    Line(term.screen_lines() as i32 - 1),
                    Column(term.columns() - 1),
                );
                term.bounds_to_string(Pos::new(Line(0), Column(0)), end)
            });
            if screen.contains(path.as_str()) || Instant::now() > deadline {
                break screen;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        assert!(
            screen.contains(path.as_str()),
            "the pasted path was never typed: {screen:?}"
        );
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        pane_holds(
            &view,
            &cx,
            "the pane never painted mouse reporting on",
            painted_mouse_reporting,
        );
        let at = view.read_with(&cx, |view, _| {
            view.path_bounds
                .borrow()
                .first()
                .copied()
                .expect("the drawn pane holds no pasted path")
                .0
        });
        let on = point(
            at.origin.x + at.size.width * 0.5,
            at.origin.y + at.size.height * 0.5,
        );
        cx.simulate_mouse_move(on, None, Modifiers::none());
        assert!(
            view.read_with(&cx, |view, _| view.hovered.borrow().is_some()),
            "the card never showed while the program owns the mouse"
        );
        cx.simulate_mouse_move(cell_center(&view, &cx, 10, 2), None, Modifiers::none());
        assert!(
            view.read_with(&cx, |view, _| view.hovered.borrow().is_none()),
            "the card never cleared while the program owns the mouse"
        );
        // The PNG is the pane's, but the directory is the test's to remove;
        // a file already gone in the pane's own cleanup is fine.
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_dir(&dir);
    }

    // ── A row dragged from the Files panel onto a pane ───────────────────

    /// A row a test drags from the Files panel, beside the pane it drops on.
    struct DropHost {
        terminal: gpui_kit::Entity<super::TerminalView>,
        files: Vec<FileDrag>,
    }

    const ROW_0: &str = "gs-test-file-row-0";
    const ROW_1: &str = "gs-test-file-row-1";

    impl Render for DropHost {
        fn render(&mut self, _: &mut Window, _: &mut gpui_kit::Context<Self>) -> impl IntoElement {
            h_flex()
                .size_full()
                .children(
                    self.files.iter().enumerate().map(|(i, drag)| {
                        drag_row(if i == 0 { ROW_0 } else { ROW_1 }, drag.clone())
                    }),
                )
                .child(div().flex_1().h_full().child(self.terminal.clone()))
        }
    }

    /// A row that drags `drag`, as the Files panel's rows do.
    fn drag_row(selector: &'static str, drag: FileDrag) -> impl IntoElement {
        div()
            .id(selector)
            .debug_selector(move || selector.into())
            .w(px(120.))
            .h(px(24.))
            .on_drag(drag, |drag, _, _, cx| cx.new(|_| drag.clone()))
    }

    /// A window with Files-panel rows to drag and the pane they drop on,
    /// built by `make`.
    fn drop_window(
        cx: &mut gpui::TestAppContext,
        files: Vec<FileDrag>,
        make: impl FnOnce(
            &mut Window,
            &mut gpui_kit::Context<super::TerminalView>,
        ) -> super::TerminalView,
    ) -> (gpui_kit::Entity<DropHost>, &mut VisualTestContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
        });
        let mut built = None;
        let (_root, cx) = cx.add_window_view(|window, cx| {
            let terminal = cx.new(|cx| make(&mut *window, cx));
            let host = cx.new(|_| DropHost { terminal, files });
            built = Some(host.clone());
            gpui_kit::base::Root::new(host, window, cx)
        });
        (built.expect("the drop host was built"), cx)
    }

    fn bounds(
        cx: &mut VisualTestContext,
        selector: &'static str,
    ) -> gpui_kit::Bounds<gpui_kit::Pixels> {
        cx.run_until_parked();
        cx.debug_bounds(selector)
            .unwrap_or_else(|| panic!("nothing drawn as {selector}"))
    }

    /// Drag the row drawn as `from` onto the middle of the pane, in steps,
    /// as a hand would, and let go there.
    fn drag_file_row(cx: &mut VisualTestContext, from: &'static str) {
        let start = bounds(cx, from).center();
        let to = bounds(cx, "terminal-input").center();
        cx.simulate_mouse_down(
            start,
            gpui_kit::MouseButton::Left,
            gpui_kit::Modifiers::none(),
        );
        for step in 1..=6 {
            let t = step as f32 / 6.;
            let at = point(
                start.x + (to.x - start.x) * t,
                start.y + (to.y - start.y) * t,
            );
            cx.simulate_mouse_move(
                at,
                Some(gpui_kit::MouseButton::Left),
                gpui_kit::Modifiers::none(),
            );
            cx.run_until_parked();
        }
        cx.simulate_mouse_up(to, gpui_kit::MouseButton::Left, gpui_kit::Modifiers::none());
        cx.run_until_parked();
    }

    /// A shell that only waits, so the pane's own shell neither writes nor
    /// exits while the test reads the bytes the pane hands its PTY. It waits
    /// on its input, so it exits as soon as the PTY closes: a reader thread
    /// that outlives its test wakes the next test's scheduler.
    #[cfg(unix)]
    fn waiting_shell() -> (String, Vec<String>) {
        (
            "/bin/sh".to_string(),
            vec![
                "-c".to_string(),
                "while read -r line; do :; done".to_string(),
            ],
        )
    }

    #[cfg(windows)]
    fn waiting_shell() -> (String, Vec<String>) {
        (
            "cmd.exe".to_string(),
            vec![
                "/d".to_string(),
                "/c".to_string(),
                "ping -n 31 127.0.0.1 >nul".to_string(),
            ],
        )
    }

    fn waiting_argv() -> Vec<String> {
        let (program, args) = waiting_shell();
        std::iter::once(program).chain(args).collect()
    }

    /// A pane beside a Files-panel row, its PTY replaced by a channel the
    /// test reads: the exact bytes the pane types. `backend` is the pane's
    /// backend argv (`None`: this computer's own shell, cmd on Windows).
    fn captured_pane(
        cx: &mut gpui::TestAppContext,
        backend: Option<Vec<String>>,
        files: Vec<FileDrag>,
    ) -> (
        gpui_kit::Entity<DropHost>,
        &mut VisualTestContext,
        channel::Receiver<rio_vt::event::Msg>,
    ) {
        let (tx, rx) = channel::channel::<rio_vt::event::Msg>();
        let (host, cx) = drop_window(cx, files, move |window, cx| {
            let mut view = super::TerminalView::build(
                super::Launch::Pty(std::env::temp_dir(), backend, waiting_shell),
                window,
                cx,
            );
            // Stop the real shell the pane started; the test reads what the
            // pane hands its PTY instead.
            if let Some(real) = view.pty.take() {
                let _ = real.send(rio_vt::event::Msg::Shutdown);
            }
            view.pty = Some(tx);
            // No backend translation: the path is typed as this computer
            // spells it, on every platform.
            view.cwd = None;
            view
        });
        (host, cx, rx)
    }

    /// Every byte the pane typed into its PTY.
    fn typed_bytes(rx: &channel::Receiver<rio_vt::event::Msg>) -> Vec<u8> {
        let mut typed = Vec::new();
        while let Ok(msg) = rx.try_recv() {
            if let rio_vt::event::Msg::Input(bytes) = msg {
                typed.extend_from_slice(&bytes);
            }
        }
        typed
    }

    /// A row dragged from the Files panel onto a local pane types its path
    /// at the prompt followed by one space, so the next dropped row does not
    /// glue onto it: plain and with a space, on every shell.
    #[gpui::test]
    fn a_file_row_dropped_on_a_local_pane_types_its_path_and_a_space(
        cx: &mut gpui::TestAppContext,
    ) {
        let (plain, spaced, expected_plain, expected_spaced) = if cfg!(windows) {
            (
                std::path::PathBuf::from(r"C:\notes.txt"),
                std::path::PathBuf::from(r"C:\my report.pdf"),
                r"C:\notes.txt ",
                r#""C:\my report.pdf" "#,
            )
        } else {
            (
                std::path::PathBuf::from("/tmp/notes.txt"),
                std::path::PathBuf::from("/tmp/my report.pdf"),
                r"/tmp/notes.txt ",
                r"/tmp/my\ report.pdf ",
            )
        };
        let (_host, cx, rx) = captured_pane(
            cx,
            None,
            vec![
                FileDrag::new(plain, "notes.txt", false),
                FileDrag::new(spaced, "my report.pdf", false),
            ],
        );

        drag_file_row(cx, ROW_0);
        assert_eq!(
            String::from_utf8_lossy(&typed_bytes(&rx)),
            expected_plain,
            "a plain name must be typed with its trailing space"
        );

        drag_file_row(cx, ROW_1);
        assert_eq!(
            String::from_utf8_lossy(&typed_bytes(&rx)),
            expected_spaced,
            "a name with a space must be quoted and typed with its trailing space"
        );
    }

    /// A name with a line end is typed as `$'...'` on a POSIX shell so the
    /// line end never reaches it: the rest of the name cannot run as a
    /// command. A WSL, SSH or remote pane gets this on Windows too.
    #[gpui::test]
    fn a_file_row_with_a_control_character_dropped_on_a_posix_pane_is_ansi_c_quoted(
        cx: &mut gpui::TestAppContext,
    ) {
        let (path, expected) = if cfg!(windows) {
            (
                std::path::PathBuf::from("C:\\tmp\\line\nbreak.txt"),
                "$'C:\\\\tmp\\\\line\\nbreak.txt' ",
            )
        } else {
            (
                std::path::PathBuf::from("/tmp/line\nbreak.txt"),
                "$'/tmp/line\\nbreak.txt' ",
            )
        };
        let (_host, cx, rx) = captured_pane(
            cx,
            Some(waiting_argv()),
            vec![FileDrag::new(path, "line\nbreak.txt", false)],
        );

        drag_file_row(cx, ROW_0);
        let typed = typed_bytes(&rx);
        assert_eq!(
            String::from_utf8_lossy(&typed),
            expected,
            "a line end in the name must be ANSI-C quoted, not typed raw"
        );
        assert!(
            typed.iter().all(|byte| !byte.is_ascii_control()),
            "a raw control byte reached the PTY: {typed:?}"
        );
    }

    /// A row dragged from the Files panel onto a remote (relay) pane is
    /// skipped like Finder's files: no local path is typed into another
    /// machine's shell, and a short notice explains why.
    #[gpui::test]
    fn a_file_row_dropped_on_a_remote_pane_is_skipped_with_a_notice(cx: &mut gpui::TestAppContext) {
        use std::io::Read as _;
        use std::net::{TcpListener, TcpStream};
        use std::time::{Duration, Instant};

        use gpui_kit::component::WindowExt as _;
        use pi_rpc::remote::{Connection, Stream};

        cx.executor().allow_parking();
        cx.update(gpui_kit::init);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let desktop = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut peer, _) = listener.accept().unwrap();
        peer.set_nonblocking(true).unwrap();
        let connection = Connection::plain(Stream::Tcp(desktop), "relay".into()).unwrap();
        let (_host, cx) = drop_window(
            cx,
            vec![FileDrag::new(
                std::path::PathBuf::from("/tmp/My Local File.txt"),
                "My Local File.txt",
                false,
            )],
            move |window, cx| {
                let terminal =
                    crate::features::remote::RelayTerminal::for_test(connection, "shell");
                super::TerminalView::new_remote("box".into(), "box".into(), terminal, window, cx)
            },
        );

        drag_file_row(cx, ROW_0);
        let deadline = Instant::now() + Duration::from_millis(300);
        let mut received = Vec::new();
        let mut buf = [0u8; 256];
        while Instant::now() < deadline {
            cx.run_until_parked();
            while let Ok(n) = peer.read(&mut buf) {
                if n == 0 {
                    break;
                }
                received.extend_from_slice(&buf[..n]);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let sent = String::from_utf8_lossy(&received);
        assert!(
            !sent.contains("terminal_input") && !sent.contains("My Local File"),
            "relay drop must not send local host paths over the relay: {sent:?}"
        );
        let notices = cx.update(|window, cx| window.notifications(cx).len());
        assert_eq!(
            notices, 1,
            "relay drop must show a short notice explaining why it was skipped"
        );
    }

    /// Neither a backend's shell nor another machine's tells it wrote:
    /// their folders aren't this computer's.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn only_a_shell_of_this_computer_tells_it_wrote(cx: &mut gpui::TestAppContext) {
        use std::net::{TcpListener, TcpStream};
        use std::time::Duration;

        use pi_rpc::remote::{Connection, Stream};

        let (backend, mut backend_cx, backend_told, _backend) = told_view(cx, |window, cx| {
            let argv = vec!["/bin/sh".into(), "-c".into(), "exec sleep 30".into()];
            let launch = super::Launch::Pty(std::env::temp_dir(), Some(argv), super::login_shell);
            super::TerminalView::build(launch, window, cx)
        });
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let desktop = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (_peer, _) = listener.accept().unwrap();
        let connection = Connection::plain(Stream::Tcp(desktop), "relay".into()).unwrap();
        let (relay, mut relay_cx, relay_told, _relay) = told_view(cx, |window, cx| {
            let terminal = crate::features::remote::RelayTerminal::for_test(connection, "shell");
            super::TerminalView::new_remote("box".into(), "box".into(), terminal, window, cx)
        });
        for _ in 0..3 {
            wake(&backend, &mut backend_cx);
            wake(&relay, &mut relay_cx);
        }
        cx.executor().advance_clock(Duration::from_secs(2));
        cx.run_until_parked();
        assert_eq!((backend_told.get(), relay_told.get()), (0, 0));
    }

    /// A pane of another machine's shell over a relay connection, and the
    /// connection's peer end: what the peer sends arrives as the pane's
    /// output, and what the pane writes its shell arrives at the peer.
    fn relay_pane(
        cx: &mut gpui::TestAppContext,
    ) -> (
        gpui_kit::Entity<super::TerminalView>,
        gpui_kit::VisualTestContext,
        pi_rpc::remote::Connection,
    ) {
        use std::net::{TcpListener, TcpStream};

        use pi_rpc::remote::{Connection, Stream};

        cx.executor().allow_parking();
        cx.update(gpui_kit::init);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let desktop = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (peer, _) = listener.accept().unwrap();
        let peer = Connection::plain(Stream::Tcp(peer), "relay".into()).unwrap();
        let (view, cx) = cx.add_window_view(|window, cx| {
            let connection = Connection::plain(Stream::Tcp(desktop), "box".into()).unwrap();
            let terminal = crate::features::remote::RelayTerminal::for_test(connection, "shell");
            super::TerminalView::new_remote("box".into(), "box".into(), terminal, window, cx)
        });
        let mut cx = cx.clone();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        cx.run_until_parked();
        (view, cx, peer)
    }

    /// The pane's shell writes `bytes`, as the relay delivers its output.
    fn shell_writes(
        peer: &pi_rpc::remote::Connection,
        bytes: &[u8],
        cx: &gpui_kit::VisualTestContext,
    ) {
        use base64::Engine as _;

        peer.send(&serde_json::json!({
            "type": "terminal_output",
            "terminal": "shell",
            "data": base64::engine::general_purpose::STANDARD.encode(bytes),
        }))
        .unwrap();
        cx.run_until_parked();
    }

    /// Everything the pane has written its shell so far (its input
    /// records), as one byte string.
    fn written(peer: &pi_rpc::remote::Connection) -> Vec<u8> {
        use base64::Engine as _;

        let mut bytes = Vec::new();
        while let Ok(message) = peer.incoming().try_recv() {
            if message["type"] == "terminal_input" {
                bytes.extend_from_slice(
                    &base64::engine::general_purpose::STANDARD
                        .decode(message["data"].as_str().expect("input is base64"))
                        .expect("input is base64"),
                );
            }
        }
        bytes
    }

    /// Waits for the pane to write its shell `expected` — and nothing
    /// after it: once the expected bytes have arrived, it keeps reading
    /// until two further polls bring nothing, so a report trailing the
    /// last expected one fails instead of passing because the helper
    /// stopped reading. The connection's own threads carry the bytes,
    /// which the test's clock doesn't wait for, so failing with what it
    /// wrote instead once the deadline passes.
    fn writes(peer: &pi_rpc::remote::Connection, expected: &[u8]) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut so_far = Vec::new();
        let mut quiet = 0;
        loop {
            let before = so_far.len();
            so_far.extend(written(peer));
            quiet = if so_far.len() == before && so_far.len() >= expected.len() {
                quiet + 1
            } else {
                0
            };
            if quiet >= 2 || std::time::Instant::now() > deadline {
                assert_eq!(so_far, expected.to_vec());
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// Nothing reaches the shell: what the pane has written stays empty.
    fn writes_nothing(peer: &pi_rpc::remote::Connection) {
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert_eq!(written(peer), Vec::<u8>::new());
    }

    /// The center of grid cell (row, col) where the pane last drew it.
    fn cell_center(
        view: &gpui_kit::Entity<super::TerminalView>,
        cx: &gpui_kit::VisualTestContext,
        row: usize,
        col: usize,
    ) -> gpui_kit::Point<gpui_kit::Pixels> {
        cx.read(|app| {
            let geometry = view.read(app).geometry.borrow();
            point(
                geometry.origin.x + geometry.cell.width * (col as f32 + 0.5),
                geometry.origin.y + geometry.cell.height * (row as f32 + 0.5),
            )
        })
    }

    /// A point beyond the window's corner: outside every pane of it,
    /// where a pane hears a release only through its outside listener.
    fn outside_the_window(cx: &gpui_kit::VisualTestContext) -> gpui_kit::Point<gpui_kit::Pixels> {
        let bounds = cx.clone().update(|window, _| window.bounds());
        point(
            bounds.origin.x + bounds.size.width + px(50.),
            bounds.origin.y + bounds.size.height + px(50.),
        )
    }

    /// How long a pointer move to `at` over the pane takes while another
    /// thread holds the terminal's lock for a second: a move that takes
    /// the lock waits it out, one that doesn't returns at once.
    fn move_without_term_lock(
        view: &gpui_kit::Entity<super::TerminalView>,
        cx: &mut gpui_kit::VisualTestContext,
        at: gpui_kit::Point<gpui_kit::Pixels>,
    ) -> std::time::Duration {
        let term = view.read_with(cx, |view, _| view.term.clone());
        let (held, holding) = std::sync::mpsc::channel();
        let busy = std::thread::spawn(move || {
            let _term = term.lock();
            held.send(()).unwrap();
            std::thread::sleep(std::time::Duration::from_secs(1));
        });
        holding.recv().unwrap();
        let start = std::time::Instant::now();
        cx.simulate_mouse_move(at, None, Modifiers::none());
        let waited = start.elapsed();
        busy.join().unwrap();
        waited
    }

    /// Waits until `holds` is true of the pane: the connection's own
    /// threads carry the bytes and the state they change, which the test's
    /// clock doesn't wait for.
    fn pane_holds(
        view: &gpui_kit::Entity<super::TerminalView>,
        cx: &gpui_kit::VisualTestContext,
        why: &str,
        holds: impl Fn(&super::TerminalView) -> bool,
    ) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !view.read_with(cx, |view, _| holds(view)) {
            assert!(std::time::Instant::now() < deadline, "{why}");
            cx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// Whether the pane's program asked for mouse reporting.
    fn mouse_reporting(view: &super::TerminalView) -> bool {
        view.term
            .lock()
            .mode()
            .intersects(rio_vt::crosswords::Mode::MOUSE_MODE)
    }

    /// Whether the pane's last paint saw its program ask for mouse
    /// reporting: moves read that paint, not the terminal's current mode.
    fn painted_mouse_reporting(view: &super::TerminalView) -> bool {
        view.geometry
            .borrow()
            .mode
            .intersects(rio_vt::crosswords::Mode::MOUSE_MODE)
    }

    /// Whether the pane holds a local selection.
    fn has_selection(
        view: &gpui_kit::Entity<super::TerminalView>,
        cx: &gpui_kit::VisualTestContext,
    ) -> bool {
        view.read_with(cx, |view, _| view.term.lock().selection.is_some())
    }

    /// A relay pane whose program turned mouse reporting on receives the
    /// press and the release, and the click leaves no local selection: the
    /// pane has no PTY, so the report must go the way its `write` does.
    #[gpui::test]
    fn a_click_in_a_mouse_aware_relay_pane_is_reported_not_selected(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, peer) = relay_pane(cx);
        shell_writes(&peer, b"\x1b[?1000;1006h", &cx);
        pane_holds(
            &view,
            &cx,
            "the program never turned mouse reporting on",
            mouse_reporting,
        );
        let at = cell_center(&view, &cx, 1, 2);
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        writes(&peer, b"\x1b[<0;3;2M\x1b[<0;3;2m");
        assert!(!has_selection(&view, &cx), "the click selected locally");
    }

    /// Shift overrides mouse reporting, as on a native terminal: the
    /// gesture selects locally and nothing reaches the program.
    #[gpui::test]
    fn shift_overrides_mouse_reporting_to_select_locally(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, peer) = relay_pane(cx);
        shell_writes(&peer, b"\x1b[?1000;1006h", &cx);
        pane_holds(
            &view,
            &cx,
            "the program never turned mouse reporting on",
            mouse_reporting,
        );
        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        let start = cell_center(&view, &cx, 1, 2);
        let end = cell_center(&view, &cx, 1, 6);
        cx.simulate_mouse_down(start, MouseButton::Left, shift);
        cx.simulate_mouse_move(end, Some(MouseButton::Left), shift);
        cx.simulate_mouse_up(end, MouseButton::Left, shift);
        assert!(
            has_selection(&view, &cx),
            "the Shift gesture did not select"
        );
        writes_nothing(&peer);
    }

    /// A press the program receives takes the pane's local selection away.
    #[gpui::test]
    fn a_reported_press_clears_the_local_selection(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, peer) = relay_pane(cx);
        shell_writes(&peer, b"\x1b[?1000;1006h", &cx);
        pane_holds(
            &view,
            &cx,
            "the program never turned mouse reporting on",
            mouse_reporting,
        );
        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        let at = cell_center(&view, &cx, 1, 2);
        let end = cell_center(&view, &cx, 1, 6);
        cx.simulate_mouse_down(at, MouseButton::Left, shift);
        cx.simulate_mouse_move(end, Some(MouseButton::Left), shift);
        cx.simulate_mouse_up(end, MouseButton::Left, shift);
        assert!(
            has_selection(&view, &cx),
            "the Shift gesture did not select"
        );
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        writes(&peer, b"\x1b[<0;3;2M");
        assert!(
            !has_selection(&view, &cx),
            "the reported press kept the selection"
        );
    }

    /// Without mouse reporting a click selects, as it always did.
    #[gpui::test]
    fn a_click_without_mouse_reporting_selects_as_before(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, peer) = relay_pane(cx);
        let at = cell_center(&view, &cx, 1, 2);
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        assert!(has_selection(&view, &cx), "the click did not select");
        writes_nothing(&peer);
    }

    /// A press nothing can receive falls through to the pane's own focus
    /// and selection, as on a terminal whose program never sees it: a
    /// relay pane whose connection ended, and one whose shell exited, both
    /// with the mode still set.
    #[gpui::test]
    fn a_press_nothing_can_receive_falls_back_to_selection(cx: &mut gpui::TestAppContext) {
        let (detached, mut dcx, peer) = relay_pane(cx);
        shell_writes(&peer, b"\x1b[?1000;1006h", &dcx);
        pane_holds(
            &detached,
            &dcx,
            "the program never turned mouse reporting on",
            mouse_reporting,
        );
        drop(peer); // EOF only detaches the pane; its screen stays.
        pane_holds(&detached, &dcx, "the pane never detached", |view| {
            view.relay
                .as_ref()
                .and_then(|shell| shell.connection.as_ref())
                .is_none()
        });
        dcx.simulate_mouse_down(
            cell_center(&detached, &dcx, 1, 2),
            MouseButton::Left,
            Modifiers::none(),
        );
        assert!(has_selection(&detached, &dcx), "the press was swallowed");

        let (view, mut cx, peer) = relay_pane(cx);
        shell_writes(&peer, b"\x1b[?1000;1006h", &cx);
        peer.send(&serde_json::json!({"type": "terminal_exit", "terminal": "shell"}))
            .unwrap();
        pane_holds(&view, &cx, "the shell never exited", |view| view.exited);
        cx.simulate_mouse_down(
            cell_center(&view, &cx, 1, 2),
            MouseButton::Left,
            Modifiers::none(),
        );
        assert!(has_selection(&view, &cx), "the press was swallowed");
    }

    /// The pane's program turns on `mode` and the pane waits until it did.
    fn program_enables(
        view: &gpui_kit::Entity<super::TerminalView>,
        cx: &mut gpui_kit::VisualTestContext,
        peer: &pi_rpc::remote::Connection,
        mode: &[u8],
    ) {
        shell_writes(peer, mode, cx);
        pane_holds(
            view,
            cx,
            "the program never turned mouse reporting on",
            mouse_reporting,
        );
    }

    /// A program that asked for button motion (1002) hears a drag once per
    /// cell it enters, not for every pixel, and the release where it ends;
    /// a hover with no button held isn't motion, so it hears nothing of it.
    #[gpui::test]
    fn a_drag_is_reported_once_per_cell_it_enters(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, peer) = relay_pane(cx);
        program_enables(&view, &mut cx, &peer, b"\x1b[?1002;1006h");
        cx.simulate_mouse_move(cell_center(&view, &cx, 1, 4), None, Modifiers::none());
        let start = cell_center(&view, &cx, 1, 2);
        let end = cell_center(&view, &cx, 1, 4);
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(
            start + point(px(1.), px(1.)),
            Some(MouseButton::Left),
            Modifiers::none(),
        );
        cx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::none());
        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
        writes(&peer, b"\x1b[<0;3;2M\x1b[<32;5;2M\x1b[<0;5;2m");
    }

    /// A program that asked only for clicks (1000) hears no motion, even
    /// while a button it received is held.
    #[gpui::test]
    fn a_click_only_program_hears_no_motion(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, peer) = relay_pane(cx);
        program_enables(&view, &mut cx, &peer, b"\x1b[?1000;1006h");
        let start = cell_center(&view, &cx, 1, 2);
        let end = cell_center(&view, &cx, 1, 4);
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::none());
        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
        writes(&peer, b"\x1b[<0;3;2M\x1b[<0;5;2m");
    }

    /// With the screen scrolled back (a legacy-mouse program on the main
    /// screen, whose wheel scrolls locally), a click on the scrollback
    /// isn't the program's: it selects locally. A click on a live row
    /// reaches the program at that row of its screen, not of the view.
    #[gpui::test]
    fn a_click_on_scrollback_selects_and_live_rows_report_their_screen_row(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, mut cx, peer) = relay_pane(cx);
        shell_writes(&peer, "line\r\n".repeat(200).as_bytes(), &cx);
        program_enables(&view, &mut cx, &peer, b"\x1b[?1000h");
        cx.simulate_event(gpui_kit::ScrollEvent {
            position: cell_center(&view, &cx, 1, 2),
            delta: gpui_kit::ScrollDelta::Lines(point(0., 3.)),
            ..Default::default()
        });
        let offset = view.read_with(&cx, |view, _| view.term.lock().display_offset());
        assert_eq!(offset, 3, "the wheel did not scroll the screen back");

        let history = cell_center(&view, &cx, 1, 2);
        cx.simulate_mouse_down(history, MouseButton::Left, Modifiers::none());
        assert!(
            has_selection(&view, &cx),
            "the click on the scrollback did not select"
        );
        cx.simulate_mouse_up(history, MouseButton::Left, Modifiers::none());

        // View row 5 is the program's row 2: legacy `ESC [ M`, then
        // button, column and row, each plus 32 and one-based.
        let live = cell_center(&view, &cx, 5, 2);
        cx.simulate_mouse_down(live, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(live, MouseButton::Left, Modifiers::none());
        writes(&peer, b"\x1b[M ##\x1b[M###");
    }

    /// A press the program received is released even when the screen
    /// scrolled back under it meanwhile: at the top row of its screen, the
    /// edge nearest the history the pointer is over, so it never stays held.
    #[gpui::test]
    fn a_release_over_scrollback_reaches_the_program_at_its_top_row(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, peer) = relay_pane(cx);
        shell_writes(&peer, "line\r\n".repeat(200).as_bytes(), &cx);
        program_enables(&view, &mut cx, &peer, b"\x1b[?1000h");
        let live = cell_center(&view, &cx, 2, 2);
        cx.simulate_mouse_down(live, MouseButton::Left, Modifiers::none());
        cx.simulate_event(gpui_kit::ScrollEvent {
            position: live,
            delta: gpui_kit::ScrollDelta::Lines(point(0., 3.)),
            ..Default::default()
        });
        cx.simulate_mouse_up(live, MouseButton::Left, Modifiers::none());
        writes(&peer, b"\x1b[M ##\x1b[M##!");
    }

    /// A drag that ends outside the pane still releases the program's
    /// button: the window's outside listener hears it, under the name
    /// the pane knows, at the cell the outside position clamps to — the
    /// pane's last — never left held.
    #[gpui::test]
    fn a_drag_ending_outside_the_pane_still_releases_its_button(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, peer) = relay_pane(cx);
        program_enables(&view, &mut cx, &peer, b"\x1b[?1000;1006h");
        cx.simulate_mouse_down(
            cell_center(&view, &cx, 1, 2),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.simulate_mouse_up(
            outside_the_window(&cx),
            MouseButton::Left,
            Modifiers::none(),
        );
        let (columns, lines) = view.read_with(&cx, |view, _| {
            let geometry = view.geometry.borrow();
            (geometry.columns, geometry.lines)
        });
        writes(
            &peer,
            format!("\x1b[<0;3;2M\x1b[<0;{columns};{lines}m").as_bytes(),
        );
    }

    /// A drag the program holds keeps being reported while the pointer is
    /// outside the pane: GPUI calls the pane's move handler only while it
    /// is hovered, so the drag that leaves it would fall silent until its
    /// release. The window's own move listener — the pane's paint
    /// registers it for its frame — carries the drag on at the cell the
    /// outside position clamps to, the pane's last, like other terminals.
    /// Hover and the pane's own gestures never reach the program from out
    /// there.
    #[gpui::test]
    fn a_reported_drag_keeps_reporting_outside_the_pane(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, peer) = relay_pane(cx);
        program_enables(&view, &mut cx, &peer, b"\x1b[?1002;1006h");
        cx.simulate_mouse_down(
            cell_center(&view, &cx, 1, 2),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.simulate_mouse_move(
            cell_center(&view, &cx, 1, 4),
            Some(MouseButton::Left),
            Modifiers::none(),
        );
        // The drag leaves the pane, still held: its motion keeps
        // reaching the program at the clamped cell, where its release
        // ends it.
        let outside = outside_the_window(&cx);
        cx.simulate_mouse_move(outside, Some(MouseButton::Left), Modifiers::none());
        cx.simulate_mouse_up(outside, MouseButton::Left, Modifiers::none());
        let (columns, lines) = view.read_with(&cx, |view, _| {
            let geometry = view.geometry.borrow();
            (geometry.columns, geometry.lines)
        });
        writes(
            &peer,
            format!(
                "\x1b[<0;3;2M\x1b[<32;5;2M\x1b[<32;{columns};{lines}M\x1b[<0;{columns};{lines}m"
            )
            .as_bytes(),
        );
        // Outside the pane a hover (nothing held) and a Shift gesture
        // are never the program's.
        cx.simulate_mouse_move(outside, None, Modifiers::none());
        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        cx.simulate_mouse_move(outside, Some(MouseButton::Left), shift);
        writes_nothing(&peer);
    }

    /// GPUI may deliver a release under another button's name (macOS turns
    /// Ctrl+click into a right click): a left press the program received
    /// whose release arrives as the right button's still releases the left
    /// one, or it would stay held.
    #[gpui::test]
    fn a_release_under_another_buttons_name_releases_the_held_one(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, peer) = relay_pane(cx);
        // The release arrives renamed, as macOS delivers it: the pane
        // keeps the renaming platform's flag, whatever runs the test.
        view.update(&mut cx, |view, _| {
            view.reported_buttons = gentle_core::terminal_mouse::ReportedButtons::new(true);
        });
        program_enables(&view, &mut cx, &peer, b"\x1b[?1000;1006h");
        let at = cell_center(&view, &cx, 1, 2);
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
        writes(&peer, b"\x1b[<0;3;2M\x1b[<0;3;2m");
    }

    /// The other half of macOS's rewriting: the press arrives as the right
    /// button (Ctrl+click), but the release only does while Ctrl stays held
    /// — let go of Ctrl first and it arrives as the left button's. The
    /// gesture decides, not the button's name: the release lets go of the
    /// reported right button, or it stays held forever, waiting for a
    /// phantom release from some later right click elsewhere in the
    /// window.
    #[gpui::test]
    fn a_ctrl_click_released_once_ctrl_is_let_go_still_releases_the_programs_button(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, mut cx, peer) = relay_pane(cx);
        // The release arrives renamed, as macOS delivers it: the pane
        // keeps the renaming platform's flag, whatever runs the test.
        view.update(&mut cx, |view, _| {
            view.reported_buttons = gentle_core::terminal_mouse::ReportedButtons::new(true);
        });
        program_enables(&view, &mut cx, &peer, b"\x1b[?1000;1006h");
        let at = cell_center(&view, &cx, 1, 2);
        // The press as GPUI delivers it, Ctrl held: the right button.
        cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
        // The release as it arrives once Ctrl was let go first: the left
        // button's name on a gesture the program knows as its right one.
        cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        writes(&peer, b"\x1b[<2;3;2M\x1b[<2;3;2m");
    }

    /// A release that belongs to another pane — a middle or right click
    /// elsewhere in the window, whose press this pane never saw — must not
    /// end this pane's reported drag: the window delivers every release
    /// to the pane's outside listener too, and there only a name the pane
    /// knows lets go of what it holds. The drag keeps reporting as the
    /// left one, and its own release over the pane still lets go of it.
    #[gpui::test]
    fn a_release_of_another_panes_gesture_does_not_end_this_panes_drag(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, mut cx, peer) = relay_pane(cx);
        program_enables(&view, &mut cx, &peer, b"\x1b[?1002;1006h");
        let at = cell_center(&view, &cx, 1, 2);
        let elsewhere = outside_the_window(&cx);
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        writes(&peer, b"\x1b[<0;3;2M");
        // A middle click in another pane, then a right one: their
        // releases reach this pane through the window, and must leave
        // its drag be.
        cx.simulate_mouse_down(elsewhere, MouseButton::Middle, Modifiers::none());
        cx.simulate_mouse_up(elsewhere, MouseButton::Middle, Modifiers::none());
        cx.simulate_mouse_down(elsewhere, MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(elsewhere, MouseButton::Right, Modifiers::none());
        // The press the program holds was drained above: nothing more
        // reaches the shell for the foreign releases.
        writes(&peer, b"");
        cx.simulate_mouse_move(
            cell_center(&view, &cx, 1, 6),
            Some(MouseButton::Left),
            Modifiers::none(),
        );
        cx.simulate_mouse_up(
            cell_center(&view, &cx, 1, 6),
            MouseButton::Left,
            Modifiers::none(),
        );
        writes(&peer, b"\x1b[<32;7;2M\x1b[<0;7;2m");
    }

    /// Where GPUI doesn't rename buttons — everywhere but macOS's
    /// Ctrl+click — a release over the pane under a name it never saw
    /// (another pane's gesture, whose press this pane never received)
    /// must not end this pane's held drag: the drag keeps reporting, and
    /// its own release still lets go of it.
    #[gpui::test]
    fn a_foreign_release_over_the_pane_does_not_end_its_drag_where_nothing_renames(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, mut cx, peer) = relay_pane(cx);
        // The pane as a platform that never renames builds it.
        view.update(&mut cx, |view, _| {
            view.reported_buttons = gentle_core::terminal_mouse::ReportedButtons::new(false);
        });
        program_enables(&view, &mut cx, &peer, b"\x1b[?1002;1006h");
        let at = cell_center(&view, &cx, 1, 2);
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        writes(&peer, b"\x1b[<0;3;2M");
        // A right press elsewhere in the window — this pane never saw
        // it — released over this pane: its name lets go of nothing.
        cx.simulate_mouse_down(
            outside_the_window(&cx),
            MouseButton::Right,
            Modifiers::none(),
        );
        cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
        writes(&peer, b"");
        // The left drag the program holds keeps moving, and its own
        // release still lets go of it.
        let end = cell_center(&view, &cx, 1, 6);
        cx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::none());
        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
        writes(&peer, b"\x1b[<32;7;2M\x1b[<0;7;2m");
    }

    /// The renaming half of the same window: where GPUI renames buttons
    /// (macOS's Ctrl+click), a release over the pane under a name it never
    /// saw is reconciled as the misnamed release of the drag it holds —
    /// except when its press was delivered outside the pane, another
    /// pane's gesture the pane recorded: then it is that gesture's
    /// release, and the drag the program holds keeps dragging.
    #[gpui::test]
    fn a_foreign_press_released_over_the_pane_does_not_end_its_renamed_drag(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, mut cx, peer) = relay_pane(cx);
        // The release arrives renamed, as macOS delivers it: the pane
        // keeps the renaming platform's flag, whatever runs the test.
        view.update(&mut cx, |view, _| {
            view.reported_buttons = gentle_core::terminal_mouse::ReportedButtons::new(true);
        });
        program_enables(&view, &mut cx, &peer, b"\x1b[?1002;1006h");
        let at = cell_center(&view, &cx, 1, 2);
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        writes(&peer, b"\x1b[<0;3;2M");
        // A right press elsewhere in the window — this pane records it
        // through its down-out listener — released over the pane: its
        // name lets go of nothing, not even by the renaming.
        cx.simulate_mouse_down(
            outside_the_window(&cx),
            MouseButton::Right,
            Modifiers::none(),
        );
        cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
        writes(&peer, b"");
        // The left drag the program holds keeps moving, and its own
        // release still lets go of it.
        let end = cell_center(&view, &cx, 1, 6);
        cx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::none());
        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
        writes(&peer, b"\x1b[<32;7;2M\x1b[<0;7;2m");
    }

    /// The mirror chord: a reported left drag is held, and a Shift+right
    /// press the program never received is let go — its release is the end
    /// of the pane's own gesture, so it must not let go of the left drag
    /// the program still holds: the drag keeps reporting as the left one.
    #[gpui::test]
    fn a_shift_right_gesture_does_not_release_a_held_reported_drag(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, peer) = relay_pane(cx);
        program_enables(&view, &mut cx, &peer, b"\x1b[?1003;1006h");
        let at = cell_center(&view, &cx, 1, 2);
        let end = cell_center(&view, &cx, 1, 6);
        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_down(at, MouseButton::Right, shift);
        cx.simulate_mouse_up(at, MouseButton::Right, shift);
        cx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::none());
        writes(&peer, b"\x1b[<0;3;2M\x1b[<32;7;2M");
    }

    /// macOS renames a Ctrl+drag's buttons: the press arrives as the
    /// right one, its moves as the left one — a name the press never
    /// had. The drag the program holds decides, as its release does, so
    /// the motion it hears carries the right button: without that, a
    /// drag-only program (1002) would hear no motion of the drag at all.
    #[gpui::test]
    fn a_renamed_drag_moves_as_the_button_the_program_holds(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, peer) = relay_pane(cx);
        program_enables(&view, &mut cx, &peer, b"\x1b[?1002;1006h");
        let start = cell_center(&view, &cx, 1, 2);
        let end = cell_center(&view, &cx, 1, 6);
        cx.simulate_mouse_down(start, MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::none());
        cx.simulate_mouse_up(end, MouseButton::Right, Modifiers::none());
        writes(&peer, b"\x1b[<2;3;2M\x1b[<34;7;2M\x1b[<2;7;2m");
    }

    /// A remote pane whose program owns the mouse receives its right-clicks,
    /// so the pane's menu stays closed; Shift+right-click keeps the press
    /// the pane's own, and the menu opens — and takes focus — with nothing
    /// reaching the program.
    #[gpui::test]
    fn a_relay_panes_menu_opens_with_shift_right_click_while_the_program_owns_the_mouse(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, mut cx, peer) = relay_pane(cx);
        program_enables(&view, &mut cx, &peer, b"\x1b[?1000;1006h");
        let at = cell_center(&view, &cx, 1, 2);
        let focused = |cx: &mut gpui_kit::VisualTestContext| {
            cx.update(|window, cx| {
                use gpui_kit::Focusable as _;
                view.focus_handle(cx).is_focused(window)
            })
        };
        // The reported press stops the bubble before the pane's menu
        // hears it: the menu stays closed and the pane keeps its focus.
        cx.update(|window, cx| {
            use gpui_kit::Focusable as _;
            view.focus_handle(cx).focus(window, cx);
        });
        cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
        writes(&peer, b"\x1b[<2;3;2M\x1b[<2;3;2m");
        assert!(
            focused(&mut cx),
            "the reported right press opened the pane's menu"
        );
        // The Shift press is the pane's own: the menu opens, takes the
        // focus from the pane, and nothing reaches the program.
        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        cx.simulate_mouse_down(at, MouseButton::Right, shift);
        cx.run_until_parked();
        assert!(
            !focused(&mut cx),
            "the Shift+right press didn't open the pane's menu"
        );
        writes_nothing(&peer);
        cx.simulate_mouse_up(at, MouseButton::Right, shift);
    }

    /// A Shift gesture over a reported right press still held ends
    /// cleanly: its left release is the end of the local gesture, not a
    /// misnamed release of the right button's, and it ends the pane's
    /// selecting, so motion reaches the program again — as the right
    /// drag the program still holds.
    #[gpui::test]
    fn a_shift_gesture_over_a_held_reported_press_ends_cleanly(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, peer) = relay_pane(cx);
        program_enables(&view, &mut cx, &peer, b"\x1b[?1003;1006h");
        let at = cell_center(&view, &cx, 1, 2);
        cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        let end = cell_center(&view, &cx, 1, 6);
        cx.simulate_mouse_down(at, MouseButton::Left, shift);
        cx.simulate_mouse_move(end, Some(MouseButton::Left), shift);
        cx.simulate_mouse_up(end, MouseButton::Left, shift);
        assert!(
            has_selection(&view, &cx),
            "the Shift gesture did not select"
        );
        // The button the program holds is still down: the move carries it.
        cx.simulate_mouse_move(
            cell_center(&view, &cx, 1, 4),
            Some(MouseButton::Left),
            Modifiers::none(),
        );
        writes(&peer, b"\x1b[<2;3;2M\x1b[<34;5;2M");
    }

    /// A press the program receives while the pane's own Shift drag is
    /// still making its selection — Shift let go of, Right pressed, Left
    /// still down — must not erase that selection: `selecting` is still
    /// true and the drag's next Left move has it to extend. A reported
    /// click still clears a selection the pane finished.
    #[gpui::test]
    fn a_reported_press_keeps_the_selection_a_local_drag_is_making(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, peer) = relay_pane(cx);
        program_enables(&view, &mut cx, &peer, b"\x1b[?1000;1006h");
        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        let start = cell_center(&view, &cx, 1, 2);
        let middle = cell_center(&view, &cx, 1, 6);
        cx.simulate_mouse_down(start, MouseButton::Left, shift);
        cx.simulate_mouse_move(middle, Some(MouseButton::Left), shift);
        assert!(
            has_selection(&view, &cx),
            "the Shift gesture did not select"
        );
        // Shift is let go of while Left still drags: the Right press is
        // the program's, reported — and the pane's own gesture goes on.
        cx.simulate_mouse_down(middle, MouseButton::Right, Modifiers::none());
        writes(&peer, b"\x1b[<2;7;2M");
        assert!(
            has_selection(&view, &cx),
            "the reported press erased the selection its drag was still making"
        );
        // The drag's next move still extends its selection.
        let end = cell_center(&view, &cx, 1, 8) + point(px(2.), px(0.));
        cx.simulate_mouse_move(end, Some(MouseButton::Left), shift);
        assert!(
            view.read_with(&cx, |view, _| {
                let term = view.term.lock();
                term.selection
                    .as_ref()
                    .and_then(|selection| selection.to_range(&term))
                    .is_some_and(|range| range.start.col.0 <= 2 && range.end.col.0 >= 8)
            }),
            "the drag's next move had no selection to extend"
        );
        // The drag's release ends its gesture and keeps the selection it
        // completed; the press the program holds is released; and the
        // reported click that follows still clears that selection.
        cx.simulate_mouse_up(end, MouseButton::Left, shift);
        assert!(
            has_selection(&view, &cx),
            "the drag's release dropped its completed selection"
        );
        cx.simulate_mouse_up(end, MouseButton::Right, Modifiers::none());
        writes(&peer, b"\x1b[<2;9;2m");
        cx.simulate_mouse_down(end, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
        writes(&peer, b"\x1b[<0;9;2M\x1b[<0;9;2m");
        assert!(
            !has_selection(&view, &cx),
            "the reported click kept the completed selection"
        );
    }

    /// A reported Left press proves the pane's own Left gesture is over:
    /// a second one can't arrive before the first's release, which the
    /// pane missed (it wasn't rendered) — the selecting it left is stale.
    /// The press ends it, the old selection clears like one a reported
    /// click always cleared, and the drag that follows reports to the
    /// program instead of extending it. A reported Right press keeps the
    /// pane's own gesture (the test above).
    #[gpui::test]
    fn a_reported_left_press_ends_a_stale_selecting_and_its_drag_reports(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, mut cx, peer) = relay_pane(cx);
        program_enables(&view, &mut cx, &peer, b"\x1b[?1002;1006h");
        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        let start = cell_center(&view, &cx, 1, 2);
        let middle = cell_center(&view, &cx, 1, 6);
        cx.simulate_mouse_down(start, MouseButton::Left, shift);
        cx.simulate_mouse_move(middle, Some(MouseButton::Left), shift);
        assert!(
            has_selection(&view, &cx),
            "the Shift gesture did not select"
        );
        // No buttonless move between them, so nothing ends the stale
        // selecting first: the Left press with Shift let go of is the
        // program's, and its own Left release was missed.
        cx.simulate_mouse_down(middle, MouseButton::Left, Modifiers::none());
        writes(&peer, b"\x1b[<0;7;2M");
        assert!(
            !has_selection(&view, &cx),
            "the reported Left press kept the stale selection"
        );
        // The drag that follows is the program's, not the dead
        // selection's to extend.
        let end = cell_center(&view, &cx, 1, 8);
        cx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::none());
        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
        writes(&peer, b"\x1b[<32;9;2M\x1b[<0;9;2m");
    }

    /// A renamed release of the pane's own Left gesture — a Shift+Left
    /// selection, with Ctrl added before the button is let go of, so macOS
    /// delivers the release as the right button's — still ends the pane's
    /// selecting: the empty selection a click leaves is cleaned up, the
    /// selection a drag made stays, and motion reporting comes back.
    #[gpui::test]
    fn a_renamed_local_release_still_ends_the_panes_selection(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, peer) = relay_pane(cx);
        // The release arrives renamed, as macOS delivers it: the pane
        // keeps the renaming platform's flag, whatever runs the test.
        view.update(&mut cx, |view, _| {
            view.reported_buttons = gentle_core::terminal_mouse::ReportedButtons::new(true);
        });
        program_enables(&view, &mut cx, &peer, b"\x1b[?1003;1006h");
        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        let start = cell_center(&view, &cx, 1, 2);
        // The click: an empty selection, cleaned up by its renamed
        // release.
        cx.simulate_mouse_down(start, MouseButton::Left, shift);
        cx.simulate_mouse_up(start, MouseButton::Right, shift);
        assert!(
            !has_selection(&view, &cx),
            "the renamed release kept the empty selection"
        );
        // The drag: its selection stays, and the pane isn't selecting
        // any more — hover motion reaches the program again.
        let end = cell_center(&view, &cx, 1, 6);
        cx.simulate_mouse_down(start, MouseButton::Left, shift);
        cx.simulate_mouse_move(end, Some(MouseButton::Left), shift);
        cx.simulate_mouse_up(end, MouseButton::Right, shift);
        assert!(
            has_selection(&view, &cx),
            "the Shift gesture did not select"
        );
        cx.simulate_mouse_move(cell_center(&view, &cx, 1, 4), None, Modifiers::none());
        writes(&peer, b"\x1b[<35;5;2M");
    }

    /// A left release that releases the press its program received also
    /// ends the pane's selecting, so a Shift gesture that started over
    /// that press can't leave motion reporting off.
    #[gpui::test]
    fn a_reported_left_release_also_ends_selecting(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, peer) = relay_pane(cx);
        program_enables(&view, &mut cx, &peer, b"\x1b[?1003;1006h");
        let at = cell_center(&view, &cx, 1, 2);
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        cx.simulate_mouse_down(at, MouseButton::Left, shift);
        cx.simulate_mouse_up(at, MouseButton::Left, shift);
        cx.simulate_mouse_move(cell_center(&view, &cx, 1, 4), None, Modifiers::none());
        writes(&peer, b"\x1b[<0;3;2M\x1b[<0;3;2m\x1b[<35;5;2M");
    }

    /// A program that asked for all motion (1003) hears a hover once per
    /// cell it enters — nothing within the cell it just heard — and hears
    /// the first motion after it turns reporting off and on again, even in
    /// the cell the pointer never left.
    #[gpui::test]
    fn an_all_motion_program_hears_each_cell_once_and_re_enabled_motion(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, mut cx, peer) = relay_pane(cx);
        program_enables(&view, &mut cx, &peer, b"\x1b[?1003;1006h");
        cx.simulate_mouse_move(cell_center(&view, &cx, 1, 2), None, Modifiers::none());
        cx.simulate_mouse_move(
            cell_center(&view, &cx, 1, 2) + point(px(1.), px(1.)),
            None,
            Modifiers::none(),
        );
        cx.simulate_mouse_move(cell_center(&view, &cx, 1, 4), None, Modifiers::none());
        writes(&peer, b"\x1b[<35;3;2M\x1b[<35;5;2M");
        shell_writes(&peer, b"\x1b[?1003;1006l", &cx);
        pane_holds(
            &view,
            &cx,
            "the pane never painted mouse reporting off",
            |view| !painted_mouse_reporting(view),
        );
        cx.simulate_mouse_move(
            cell_center(&view, &cx, 1, 4) + point(px(1.), px(1.)),
            None,
            Modifiers::none(),
        );
        shell_writes(&peer, b"\x1b[?1003;1006h", &cx);
        pane_holds(
            &view,
            &cx,
            "the pane never painted mouse reporting on",
            painted_mouse_reporting,
        );
        cx.simulate_mouse_move(
            cell_center(&view, &cx, 1, 4) + point(px(2.), px(2.)),
            None,
            Modifiers::none(),
        );
        writes(&peer, b"\x1b[<35;5;2M");
    }

    /// The pointer moving over a pane whose program asked for no mouse
    /// reporting doesn't wait for the terminal, which the shell's output
    /// may hold busy: the move must not take its lock.
    #[gpui::test]
    fn a_move_without_mouse_reporting_does_not_wait_for_the_terminal(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, mut cx, _peer) = relay_pane(cx);
        cx.simulate_mouse_move(cell_center(&view, &cx, 1, 2), None, Modifiers::none());
        let waited = {
            let at = cell_center(&view, &cx, 1, 4);
            move_without_term_lock(&view, &mut cx, at)
        };
        assert!(
            waited < std::time::Duration::from_millis(500),
            "the move waited {waited:?} for the terminal"
        );
    }

    /// Moves with nothing to report — over the scrollback, which is no
    /// cell of the program's screen, or into a pane whose connection
    /// ended — don't wait for the terminal either: the shell's output may
    /// hold its lock, and motion comes at the display's rate.
    #[gpui::test]
    fn an_unreportable_move_under_all_motion_reporting_does_not_wait_for_the_terminal(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, mut cx, peer) = relay_pane(cx);
        shell_writes(&peer, "line\r\n".repeat(200).as_bytes(), &cx);
        program_enables(&view, &mut cx, &peer, b"\x1b[?1003h");
        // A live cell is heard first, so the move over the scrollback the
        // wheel brings under the pointer differs from a cell already heard.
        cx.simulate_mouse_move(cell_center(&view, &cx, 5, 2), None, Modifiers::none());
        writes(&peer, b"\x1b[MC#&");
        cx.simulate_event(gpui_kit::ScrollEvent {
            position: cell_center(&view, &cx, 5, 2),
            delta: gpui_kit::ScrollDelta::Lines(point(0., 3.)),
            ..Default::default()
        });
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        // View row 1 is three rows into the history: no cell of the
        // program's screen, so the move must not report it.
        let history = {
            let at = cell_center(&view, &cx, 1, 2);
            move_without_term_lock(&view, &mut cx, at)
        };
        assert!(
            history < std::time::Duration::from_millis(500),
            "the move over the history waited {history:?} for the terminal"
        );
        // A live row of a detached pane: nothing is left to receive its
        // report, so the move must not report it either.
        drop(peer);
        pane_holds(&view, &cx, "the pane never detached", |view| {
            view.relay
                .as_ref()
                .and_then(|shell| shell.connection.as_ref())
                .is_none()
        });
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let detached = {
            let at = cell_center(&view, &cx, 5, 2);
            move_without_term_lock(&view, &mut cx, at)
        };
        assert!(
            detached < std::time::Duration::from_millis(500),
            "the move into the detached pane waited {detached:?} for the terminal"
        );
    }

    /// A relay pane whose connection is closing — its user chose End
    /// terminal — has nothing left to receive reports either, like a
    /// detached one: its moves must not take the terminal's lock, which
    /// the shell's output may hold, for motion at the display's rate.
    #[gpui::test]
    fn a_move_on_a_closing_relay_does_not_wait_for_the_terminal(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, peer) = relay_pane(cx);
        program_enables(&view, &mut cx, &peer, b"\x1b[?1003;1006h");
        view.read_with(&cx, |view, _| {
            view.relay
                .as_ref()
                .and_then(|relay| relay.connection.as_ref())
                .expect("the pane is attached")
                .end()
                .unwrap();
        });
        let waited = {
            let at = cell_center(&view, &cx, 5, 2);
            move_without_term_lock(&view, &mut cx, at)
        };
        assert!(
            waited < std::time::Duration::from_millis(500),
            "the move on the closing relay waited {waited:?} for the terminal"
        );
    }

    /// The user ends the relay: while its connection is closing it takes
    /// input silently (remote's `input` returns Ok without sending), so a
    /// press delivers to nothing — it falls back to the pane's own
    /// selection instead of being swallowed as the program's.
    #[gpui::test]
    fn a_press_on_a_closing_relay_selects_locally(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, peer) = relay_pane(cx);
        program_enables(&view, &mut cx, &peer, b"\x1b[?1000;1006h");
        view.read_with(&cx, |view, _| {
            view.relay
                .as_ref()
                .and_then(|relay| relay.connection.as_ref())
                .expect("the pane is attached")
                .end()
                .unwrap();
        });
        cx.simulate_mouse_down(
            cell_center(&view, &cx, 1, 2),
            MouseButton::Left,
            Modifiers::none(),
        );
        assert!(has_selection(&view, &cx), "the press was swallowed");
        writes_nothing(&peer);
    }

    /// Motion is deduplicated by the program's screen cell, not the view's:
    /// with legacy all-motion reporting the wheel scrolls the view locally,
    /// so after a scroll the same viewport cell is another cell of the
    /// program's screen, and a move within it is reported again.
    #[gpui::test]
    fn motion_is_deduplicated_by_the_programs_screen_cell(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, peer) = relay_pane(cx);
        shell_writes(&peer, "line\r\n".repeat(200).as_bytes(), &cx);
        program_enables(&view, &mut cx, &peer, b"\x1b[?1003h");
        cx.simulate_mouse_move(cell_center(&view, &cx, 5, 2), None, Modifiers::none());
        // Legacy X10 encoding: ESC [ M, motion without a button, then
        // column and row — screen row 5 while nothing is scrolled back.
        writes(&peer, b"\x1b[MC#&");
        cx.simulate_event(gpui_kit::ScrollEvent {
            position: cell_center(&view, &cx, 5, 2),
            delta: gpui_kit::ScrollDelta::Lines(point(0., 3.)),
            ..Default::default()
        });
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        // Three rows scrolled back: view row 5 is the program's row 2.
        cx.simulate_mouse_move(cell_center(&view, &cx, 5, 2), None, Modifiers::none());
        writes(&peer, b"\x1b[MC##");
    }

    /// A motion the program can't receive (the pointer over the
    /// scrollback, which has no row on its screen) isn't remembered as
    /// one it heard: the same view cell reports once the wheel brings it
    /// back to the live screen.
    #[gpui::test]
    fn a_history_hover_does_not_suppress_a_later_live_motion(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, peer) = relay_pane(cx);
        shell_writes(&peer, "line\r\n".repeat(200).as_bytes(), &cx);
        program_enables(&view, &mut cx, &peer, b"\x1b[?1003h");
        cx.simulate_event(gpui_kit::ScrollEvent {
            position: cell_center(&view, &cx, 1, 2),
            delta: gpui_kit::ScrollDelta::Lines(point(0., 3.)),
            ..Default::default()
        });
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        // View row 1 is three rows into the history: no row of the
        // program's screen, so nothing is delivered.
        cx.simulate_mouse_move(cell_center(&view, &cx, 1, 2), None, Modifiers::none());
        writes_nothing(&peer);
        cx.simulate_event(gpui_kit::ScrollEvent {
            position: cell_center(&view, &cx, 1, 2),
            delta: gpui_kit::ScrollDelta::Lines(point(0., -3.)),
            ..Default::default()
        });
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        // Back at the live screen, the same view cell is its row 1.
        cx.simulate_mouse_move(cell_center(&view, &cx, 1, 2), None, Modifiers::none());
        writes(&peer, b"\x1b[MC#\"");
    }

    /// The offset a move maps its viewport row by follows the scroll at
    /// once, not the next paint: scrolled back to the live screen, a move
    /// that arrives before the repaint the scroll asked for still reaches
    /// the program at its row — where the offset the last paint saw would
    /// put it over the history and drop it. The test's parked loop would
    /// repaint first, so the two events are dispatched as the platform
    /// delivers them, back to back, without parking in between.
    #[gpui::test]
    fn a_move_after_a_scroll_is_reported_without_a_redraw(cx: &mut gpui::TestAppContext) {
        use gpui::InputEvent as _;

        let (view, mut cx, peer) = relay_pane(cx);
        shell_writes(&peer, "line\r\n".repeat(200).as_bytes(), &cx);
        program_enables(&view, &mut cx, &peer, b"\x1b[?1003h");
        // The wheel scrolls back three rows, and the pane paints it:
        // the offset a move maps by is the one that paint saw.
        cx.simulate_event(gpui_kit::ScrollEvent {
            position: cell_center(&view, &cx, 1, 2),
            delta: gpui_kit::ScrollDelta::Lines(point(0., 3.)),
            ..Default::default()
        });
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert_eq!(
            view.read_with(&cx, |view, _| view.geometry.borrow().offset),
            3,
            "the pane's paint never saw the scrollback"
        );
        // Back at the live screen, its repaint still pending: a move
        // onto view row 1 is the program's row 1, not three rows into
        // the history the stale painted offset would claim.
        let at = cell_center(&view, &cx, 1, 2);
        let scrolled = gpui_kit::ScrollEvent {
            position: at,
            delta: gpui_kit::ScrollDelta::Lines(point(0., -3.)),
            ..Default::default()
        };
        let moved = gpui_kit::MouseMoveEvent {
            position: at,
            modifiers: Modifiers::none(),
            pressed_button: None,
        };
        cx.update(|window, cx| {
            window.dispatch_event(scrolled.to_platform_input(), cx);
            window.dispatch_event(moved.to_platform_input(), cx);
        });
        writes(&peer, b"\x1b[MC#\"");
    }

    /// A keystroke's jump back to the live screen is the pointer's too,
    /// at once: a move that arrives before the repaint the keystroke
    /// asked for still reaches the program at its row, without a
    /// redraw in between.
    #[gpui::test]
    fn a_move_after_an_inputs_scroll_to_the_live_screen_is_reported_without_a_redraw(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::InputEvent as _;

        let (view, mut cx, peer) = relay_pane(cx);
        shell_writes(&peer, "line\r\n".repeat(200).as_bytes(), &cx);
        program_enables(&view, &mut cx, &peer, b"\x1b[?1003h");
        cx.simulate_event(gpui_kit::ScrollEvent {
            position: cell_center(&view, &cx, 1, 2),
            delta: gpui_kit::ScrollDelta::Lines(point(0., 3.)),
            ..Default::default()
        });
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert_eq!(
            view.read_with(&cx, |view, _| view.geometry.borrow().offset),
            3,
            "the pane's paint never saw the scrollback"
        );
        // The keystroke scrolls to the live screen, its repaint still
        // pending: the move onto view row 1 is the program's row 1,
        // and the keystroke itself reaches the program first.
        let at = cell_center(&view, &cx, 1, 2);
        let moved = gpui_kit::MouseMoveEvent {
            position: at,
            modifiers: Modifiers::none(),
            pressed_button: None,
        };
        cx.update(|window, cx| {
            view.update(cx, |view, cx| view.input(b"k".to_vec(), cx));
            window.dispatch_event(moved.to_platform_input(), cx);
        });
        writes(&peer, b"k\x1b[MC#\"");
    }

    /// The mode a move reads is the one painted, for pace; the mode the
    /// report obeys is the one live: a program whose reporting turned off
    /// before the pane was told (a local pane's engine thread applies it at
    /// once, and tells the pane afterwards) hears no motion sent under the
    /// stale painted mode. The pane here is a relay's, its term applied by
    /// hand to that instant: told only later, as its engine would.
    #[gpui::test]
    fn a_motion_after_reporting_turned_off_is_not_sent(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, peer) = relay_pane(cx);
        program_enables(&view, &mut cx, &peer, b"\x1b[?1003;1006h");
        cx.simulate_mouse_move(cell_center(&view, &cx, 1, 2), None, Modifiers::none());
        writes(&peer, b"\x1b[<35;3;2M");
        view.read_with(&cx, |view, _| {
            Processor::default().advance(&mut *view.term.lock(), b"\x1b[?1003;1006l");
        });
        let reporting = view.read_with(&cx, |view, _| mouse_reporting(view));
        assert!(!reporting, "the disable never reached the term");
        // The move arrives before the pane is told of the change (the
        // event it would be told by is still queued): its report must
        // still ask the term, not trust its paint.
        cx.simulate_mouse_move(cell_center(&view, &cx, 1, 4), None, Modifiers::none());
        writes_nothing(&peer);
    }

    /// The mode a move reads is the one painted, for pace; the drag and
    /// motion bits its report obeys are the ones live: a program that
    /// switched from all-motion (1003) to click-only (1000) before the
    /// pane's next paint must never hear the motion its stale paint
    /// promised — the same instant its engine would tell the pane.
    #[gpui::test]
    fn a_motion_after_the_program_dropped_to_click_only_reporting_is_not_sent(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, mut cx, peer) = relay_pane(cx);
        program_enables(&view, &mut cx, &peer, b"\x1b[?1003;1006h");
        cx.simulate_mouse_move(cell_center(&view, &cx, 1, 2), None, Modifiers::none());
        writes(&peer, b"\x1b[<35;3;2M");
        // Click-only (1000), applied to the term by hand: told only
        // later, as its engine would.
        view.read_with(&cx, |view, _| {
            Processor::default().advance(&mut *view.term.lock(), b"\x1b[?1000h");
        });
        view.read_with(&cx, |view, _| {
            use rio_vt::crosswords::Mode;
            assert!(
                view.geometry.borrow().mode.contains(Mode::MOUSE_MOTION),
                "the pane's paint no longer promises motion"
            );
            assert!(
                !view.term.lock().mode().contains(Mode::MOUSE_MOTION),
                "the program never dropped motion reporting"
            );
        });
        cx.simulate_mouse_move(cell_center(&view, &cx, 1, 4), None, Modifiers::none());
        writes_nothing(&peer);
    }

    /// The same live re-check keeps a drag the program received moving:
    /// switching from all-motion (1003) to drag-only (1002) before the
    /// pane's next paint must not drop the held drag's motion with the
    /// stale motion bit.
    #[gpui::test]
    fn a_held_drag_keeps_reporting_after_the_program_dropped_to_drag_only_reporting(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, mut cx, peer) = relay_pane(cx);
        program_enables(&view, &mut cx, &peer, b"\x1b[?1003;1006h");
        let start = cell_center(&view, &cx, 1, 2);
        let end = cell_center(&view, &cx, 1, 6);
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
        writes(&peer, b"\x1b[<0;3;2M");
        // Drag-only (1002), applied to the term by hand: told only
        // later, as its engine would.
        view.read_with(&cx, |view, _| {
            Processor::default().advance(&mut *view.term.lock(), b"\x1b[?1002h");
        });
        view.read_with(&cx, |view, _| {
            use rio_vt::crosswords::Mode;
            assert!(
                view.geometry.borrow().mode.contains(Mode::MOUSE_MOTION),
                "the pane's paint no longer promises motion"
            );
            assert!(
                view.term.lock().mode().contains(Mode::MOUSE_DRAG),
                "the program never asked for drags"
            );
        });
        cx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::none());
        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
        writes(&peer, b"\x1b[<32;7;2M\x1b[<0;7;2m");
    }

    /// The same live decision must not lose an upgrade either: a
    /// program that asked only for clicks (1000) and upgraded to drag
    /// reporting (1002) before the pane's next paint — no redraw between
    /// the mode change and the drag — keeps hearing the drag it holds,
    /// instead of a press and a release with nothing between them. The
    /// hover with nothing held keeps reading the mode as last painted.
    #[gpui::test]
    fn a_drag_keeps_reporting_when_the_program_upgrades_to_drag_reporting(
        cx: &mut gpui::TestAppContext,
    ) {
        use rio_vt::crosswords::Mode;

        let (view, mut cx, peer) = relay_pane(cx);
        program_enables(&view, &mut cx, &peer, b"\x1b[?1000;1006h");
        let start = cell_center(&view, &cx, 1, 2);
        let end = cell_center(&view, &cx, 1, 6);
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
        // Drag reporting (1002), applied to the term by hand: told only
        // later, as its engine would; no paint has seen it.
        view.read_with(&cx, |view, _| {
            Processor::default().advance(&mut *view.term.lock(), b"\x1b[?1002h");
        });
        view.read_with(&cx, |view, _| {
            assert!(
                !view.geometry.borrow().mode.contains(Mode::MOUSE_DRAG),
                "the pane's paint already promised drags"
            );
            assert!(
                view.term.lock().mode().contains(Mode::MOUSE_DRAG),
                "the program never asked for drags"
            );
        });
        cx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::none());
        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
        writes(&peer, b"\x1b[<0;3;2M\x1b[<32;7;2M\x1b[<0;7;2m");
    }

    /// A program that turns reporting off and on again within one record
    /// (nothing the pane could paint in between sees it off) starts a
    /// mode session that hasn't heard any cell: the motion within the
    /// cell the old one last heard is reported to it, not suppressed as a
    /// repeat.
    #[gpui::test]
    fn motion_is_reported_again_when_reporting_toggles_within_a_record(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, mut cx, peer) = relay_pane(cx);
        program_enables(&view, &mut cx, &peer, b"\x1b[?1003;1006h");
        cx.simulate_mouse_move(cell_center(&view, &cx, 1, 2), None, Modifiers::none());
        writes(&peer, b"\x1b[<35;3;2M");
        // The title mark tells when the record was processed; no paint can
        // observe the mode off in between — both changes came at once.
        shell_writes(
            &peer,
            b"\x1b[?1003;1006l\x1b[?1003;1006h\x1b]2;again\x07",
            &cx,
        );
        pane_holds(&view, &cx, "the mode toggle never arrived", |view| {
            view.osc_title.as_deref() == Some("again")
        });
        cx.simulate_mouse_move(cell_center(&view, &cx, 1, 2), None, Modifiers::none());
        writes(&peer, b"\x1b[<35;3;2M");
    }

    /// A release the program receives tells it where the pointer is: the
    /// motion dedup follows it there, so a move within the released cell
    /// isn't reported as one the program hasn't heard — and the first
    /// move into the cell an earlier press was at is.
    #[gpui::test]
    fn a_delivered_release_tells_the_motion_dedup_where_the_pointer_is(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, mut cx, peer) = relay_pane(cx);
        program_enables(&view, &mut cx, &peer, b"\x1b[?1003;1006h");
        let start = cell_center(&view, &cx, 1, 2);
        let end = cell_center(&view, &cx, 1, 6);
        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
        writes(&peer, b"\x1b[<0;3;2M");
        // The Shift gesture moves the pointer without the program hearing
        // motion of it; its release reaches the program at the new cell.
        cx.simulate_mouse_move(end, Some(MouseButton::Left), shift);
        cx.simulate_mouse_up(end, MouseButton::Left, shift);
        writes(&peer, b"\x1b[<0;7;2m");
        // A move within the released cell is the repeat the release
        // already told the program about.
        cx.simulate_mouse_move(end + point(px(1.), px(1.)), None, Modifiers::none());
        writes_nothing(&peer);
        // The cell the press was at is one the program hasn't heard since:
        // the move into it reports.
        cx.simulate_mouse_move(start, None, Modifiers::none());
        writes(&peer, b"\x1b[<35;3;2M");
    }

    /// A program's held buttons don't survive its mouse-reporting session:
    /// when reporting turns off — the engine's mode-change event, against
    /// the mode as it is — the presses it holds end with the session, so a
    /// later session never hears a phantom drag or release of a press it
    /// never received.
    #[gpui::test]
    fn held_reported_buttons_do_not_survive_a_reporting_session(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, peer) = relay_pane(cx);
        program_enables(&view, &mut cx, &peer, b"\x1b[?1002;1006h");
        cx.simulate_mouse_down(
            cell_center(&view, &cx, 1, 2),
            MouseButton::Left,
            Modifiers::none(),
        );
        writes(&peer, b"\x1b[<0;3;2M");
        shell_writes(&peer, b"\x1b[?1002;1006l", &cx);
        pane_holds(&view, &cx, "reporting never turned off", |view| {
            !mouse_reporting(view)
        });
        shell_writes(&peer, b"\x1b[?1003;1006h", &cx);
        pane_holds(
            &view,
            &cx,
            "reporting never turned back on",
            painted_mouse_reporting,
        );
        // The new session never received the press: the still-held
        // button drags as nothing, and its release is no phantom of
        // the old session's.
        cx.simulate_mouse_move(
            cell_center(&view, &cx, 1, 6),
            Some(MouseButton::Left),
            Modifiers::none(),
        );
        cx.simulate_mouse_up(
            cell_center(&view, &cx, 1, 6),
            MouseButton::Left,
            Modifiers::none(),
        );
        // The press was drained above: the new session hears the move
        // as the hover it is — no drag, no release, no phantom.
        writes(&peer, b"\x1b[<35;7;2M");
    }

    /// The pane's own selection gesture survives the program's mouse
    /// session ending: ending the session takes the presses the program
    /// holds, never the gesture the pane holds — so the release that ends
    /// it still does, under whichever name it arrives (macOS delivers a
    /// Left release as the right button's once Ctrl was added), instead
    /// of leaving the pane selecting forever.
    #[gpui::test]
    fn a_local_selection_survives_the_programs_mouse_session(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, peer) = relay_pane(cx);
        // The release arrives renamed, as macOS delivers it: the pane
        // keeps the renaming platform's flag, whatever runs the test.
        view.update(&mut cx, |view, _| {
            view.reported_buttons = gentle_core::terminal_mouse::ReportedButtons::new(true);
        });
        program_enables(&view, &mut cx, &peer, b"\x1b[?1003;1006h");
        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        let start = cell_center(&view, &cx, 1, 2);
        let end = cell_center(&view, &cx, 1, 6);
        cx.simulate_mouse_down(start, MouseButton::Left, shift);
        cx.simulate_mouse_move(end, Some(MouseButton::Left), shift);
        assert!(
            view.read_with(&cx, |view, _| view.selecting),
            "the Shift gesture did not select"
        );
        // The program stops taking mouse reports while the gesture is
        // held: its session ends, and with it the presses it holds —
        // never the pane's own gesture.
        shell_writes(&peer, b"\x1b[?1003;1006l", &cx);
        pane_holds(&view, &cx, "reporting never turned off", |view| {
            !mouse_reporting(view)
        });
        // Ctrl added before the button is let go of: the release arrives
        // as the right button's name — and still ends the pane's own
        // Left gesture, so the pane isn't selecting any more.
        cx.simulate_mouse_up(end, MouseButton::Right, shift);
        assert!(
            !view.read_with(&cx, |view, _| view.selecting),
            "the renamed release left the pane selecting"
        );
        assert!(
            has_selection(&view, &cx),
            "the renamed release took the selection away"
        );
        writes_nothing(&peer);
    }

    /// A release the pane never heard — let go outside it under a name it
    /// couldn't reconcile, or while the pane wasn't rendered — must not
    /// leave its press dragging on every later move: a move with no button
    /// down releases the presses still held at the cell the pointer is at,
    /// and goes on as the hover it is. Wayland reports no button after the
    /// first of two releases of a chord, so only where a buttonless move
    /// means nothing is down.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    #[gpui::test]
    fn a_buttonless_move_releases_a_press_whose_release_never_arrived(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, mut cx, peer) = relay_pane(cx);
        program_enables(&view, &mut cx, &peer, b"\x1b[?1003;1006h");
        let at = cell_center(&view, &cx, 1, 2);
        // The press as macOS delivers a Ctrl+click: the right button.
        cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
        writes(&peer, b"\x1b[<2;3;2M");
        // The release outside the pane, once Ctrl was let go of first:
        // the left button's name, one the pane's outside listener can't
        // reconcile — the press it holds survives it.
        cx.simulate_mouse_up(
            outside_the_window(&cx),
            MouseButton::Left,
            Modifiers::none(),
        );
        writes(&peer, b"");
        // Nothing is down: the missed release at the move's cell — a
        // move within it is the repeat the release already told the
        // program about — and the next cell is the hover it always was.
        cx.simulate_mouse_move(cell_center(&view, &cx, 1, 4), None, Modifiers::none());
        writes(&peer, b"\x1b[<2;5;2m");
        cx.simulate_mouse_move(cell_center(&view, &cx, 1, 6), None, Modifiers::none());
        writes(&peer, b"\x1b[<35;7;2M");
    }

    /// A buttonless move with Shift held still recovers the releases the
    /// pane missed: the gates that keep the pane's own gestures from the
    /// program keep the move's new motion out, but a press the program
    /// already received must not stay held waiting for a release that
    /// never comes — the recovery runs before those gates. Without it,
    /// the next Right press would reach the program as a second down
    /// before any up.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    #[gpui::test]
    fn a_shift_held_buttonless_move_still_releases_a_missed_press(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, peer) = relay_pane(cx);
        program_enables(&view, &mut cx, &peer, b"\x1b[?1003;1006h");
        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        let at = cell_center(&view, &cx, 1, 2);
        // The press as macOS delivers a Ctrl+click: the right button.
        cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
        writes(&peer, b"\x1b[<2;3;2M");
        // The release outside the window, under the left button's name:
        // one the pane's outside listener can't reconcile — the press
        // it holds survives it.
        cx.simulate_mouse_up(
            outside_the_window(&cx),
            MouseButton::Left,
            Modifiers::none(),
        );
        writes(&peer, b"");
        // The pointer moves over the pane with no button down, Shift
        // held: the recovery ends the press the program holds, at the
        // cell the move is at, and the gates keep the Shift move's own
        // motion from the program.
        cx.simulate_mouse_move(cell_center(&view, &cx, 1, 4), None, shift);
        writes(&peer, b"\x1b[<2;5;2m");
        // Shift let go of: the move that follows is the hover it is, not
        // the drag of a press the program no longer holds.
        cx.simulate_mouse_move(cell_center(&view, &cx, 1, 6), None, Modifiers::none());
        writes(&peer, b"\x1b[<35;7;2M");
    }

    /// The same recovery from beyond the pane's bounds: a buttonless
    /// move the window delivers while the pointer is outside the pane,
    /// Shift held, still ends a press the program holds — at the cell
    /// the outside position clamps to, the pane's last — and its gates
    /// still keep the Shift move's own motion out.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    #[gpui::test]
    fn a_shift_held_buttonless_move_outside_still_releases_a_missed_press(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, mut cx, peer) = relay_pane(cx);
        program_enables(&view, &mut cx, &peer, b"\x1b[?1003;1006h");
        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        cx.simulate_mouse_down(
            cell_center(&view, &cx, 1, 2),
            MouseButton::Right,
            Modifiers::none(),
        );
        writes(&peer, b"\x1b[<2;3;2M");
        cx.simulate_mouse_up(
            outside_the_window(&cx),
            MouseButton::Left,
            Modifiers::none(),
        );
        writes(&peer, b"");
        let outside = outside_the_window(&cx);
        cx.simulate_mouse_move(outside, None, shift);
        let (columns, lines) = view.read_with(&cx, |view, _| {
            let geometry = view.geometry.borrow();
            (geometry.columns, geometry.lines)
        });
        writes(&peer, format!("\x1b[<2;{columns};{lines}m").as_bytes());
    }

    /// Where the window's leave ends what's held — native Wayland, whose
    /// compositor delivers a button's release only to the surface the
    /// pointer is on, and takes that focus with the leave: an overview or
    /// a workspace switch grabs the pointer mid-drag and its release
    /// never arrives (X11 never enables it: its implicit grab keeps a
    /// held drag's events — the release included — coming after the
    /// normal-mode leave at the window's edge) — the presses the
    /// program holds are let go of when the window reports the pointer
    /// left it, at the cell it left at, and so is the pane's own Left
    /// gesture, a Shift selection whose release the same focus took:
    /// the selection its drag completed stays. Without that, and
    /// without a buttonless move to recover by (Wayland reports no
    /// button after the first release of a chord, which is still
    /// held), the program sees its drag on every hover until its next
    /// click, and the pane keeps selecting.
    #[gpui::test]
    fn a_window_leave_releases_the_presses_whose_releases_it_took(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, peer) = relay_pane(cx);
        // The window's leave ends what's held, as a native-Wayland
        // build builds the pane: the pane keeps the platform's flag,
        // whatever runs it.
        view.update(&mut cx, |view, _| view.leave_releases_held = true);
        program_enables(&view, &mut cx, &peer, b"\x1b[?1003;1006h");
        pane_holds(
            &view,
            &cx,
            "the pane's paint never saw the program's mode",
            painted_mouse_reporting,
        );
        let at = cell_center(&view, &cx, 1, 2);
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        writes(&peer, b"\x1b[<0;3;2M");
        // The compositor takes the pointer mid-drag: the window reports
        // the pointer left it, and no release follows.
        cx.simulate_event(MouseExitEvent {
            position: at,
            pressed_button: Some(MouseButton::Left),
            ..Default::default()
        });
        writes(&peer, b"\x1b[<0;3;2m");
        // The pointer comes back over the pane: the hover it always
        // was, not the drag of a press the program no longer holds.
        cx.simulate_mouse_move(cell_center(&view, &cx, 1, 6), None, Modifiers::none());
        writes(&peer, b"\x1b[<35;7;2M");
        // A Shift selection the same leave ends: the compositor took
        // the pointer with its button still down, so its release never
        // arrives — the selection the drag completed stays, and the
        // motion the stuck gesture blocked reaches the program again.
        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        let end = cell_center(&view, &cx, 1, 6);
        cx.simulate_mouse_down(at, MouseButton::Left, shift);
        cx.simulate_mouse_move(end, Some(MouseButton::Left), shift);
        assert!(
            has_selection(&view, &cx),
            "the Shift gesture did not select"
        );
        cx.simulate_event(MouseExitEvent {
            position: end,
            pressed_button: Some(MouseButton::Left),
            modifiers: shift,
        });
        assert!(
            has_selection(&view, &cx),
            "the window's leave dropped the drag's selection"
        );
        // The move that proves the gesture ended carries a held button,
        // which the pane's own buttonless-move recovery (macOS,
        // Windows) never sees: only the leave could have ended it. A
        // button the program holds nothing of moves as the hover it
        // is — not as an extension of a gesture that never ended.
        cx.simulate_mouse_move(
            cell_center(&view, &cx, 1, 8),
            Some(MouseButton::Left),
            Modifiers::none(),
        );
        writes(&peer, b"\x1b[<35;9;2M");
    }

    /// A local gesture whose release never arrived under a name the pane
    /// could reconcile — Shift+left-drag, the button let go of outside
    /// the pane with Ctrl added, so macOS delivers it as the right
    /// button's, which the outside listener refuses to rename — must not
    /// leave the pane selecting forever: the buttonless move that comes
    /// back ends the stale gesture, keeps its completed selection, and
    /// motion reaches the program again.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    #[gpui::test]
    fn a_buttonless_move_ends_a_stale_local_gesture(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, peer) = relay_pane(cx);
        // The release arrives renamed, as macOS delivers it: the pane
        // keeps the renaming platform's flag, whatever runs the test.
        view.update(&mut cx, |view, _| {
            view.reported_buttons = gentle_core::terminal_mouse::ReportedButtons::new(true);
        });
        program_enables(&view, &mut cx, &peer, b"\x1b[?1003;1006h");
        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        let start = cell_center(&view, &cx, 1, 2);
        let end = cell_center(&view, &cx, 1, 6);
        cx.simulate_mouse_down(start, MouseButton::Left, shift);
        cx.simulate_mouse_move(end, Some(MouseButton::Left), shift);
        assert!(
            view.read_with(&cx, |view, _| view.selecting),
            "the Shift gesture did not select"
        );
        // The button is let go of outside the pane, with Ctrl added
        // before it: the release arrives as the right button's name,
        // which an outside release never reconciles — the pane keeps
        // its gesture, still selecting, its release lost.
        let ctrl = Modifiers {
            control: true,
            ..Modifiers::default()
        };
        cx.simulate_mouse_up(outside_the_window(&cx), MouseButton::Right, ctrl);
        assert!(
            view.read_with(&cx, |view, _| view.selecting),
            "the outside release ended the pane's own gesture"
        );
        // The modifiers are let go of, and the pointer comes back over
        // the pane with no button down: the stale gesture ends, its
        // completed selection stays, and the hover motion the stuck
        // gesture blocked reaches the program again.
        cx.simulate_mouse_move(cell_center(&view, &cx, 1, 4), None, Modifiers::none());
        assert!(
            !view.read_with(&cx, |view, _| view.selecting),
            "the pane stayed selecting after the buttonless move"
        );
        assert!(
            has_selection(&view, &cx),
            "the stale gesture's selection was taken away"
        );
        writes(&peer, b"\x1b[<35;5;2M");
    }

    /// A shell of this computer that moved while writing nothing is read
    /// again when its pane gains focus, not before.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_local_shells_folder_is_read_again_on_focus(cx: &mut gpui::TestAppContext) {
        use std::time::{Duration, Instant};

        use gpui_kit::Focusable as _;

        let dir = std::env::temp_dir().join(format!(
            "gentle-shell-focus-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let moved = dir.join("moved");
        std::fs::create_dir_all(&moved).unwrap();
        let opened = dir.clone();
        let (view, mut cx, _, _subscription) = told_view(cx, |window, cx| {
            let shell = || {
                let script = "cd moved && exec sleep 30";
                ("/bin/sh".to_string(), vec!["-c".to_string(), script.into()])
            };
            super::TerminalView::with_shell(opened, shell, window, cx)
        });
        let expected = moved.canonicalize().unwrap();
        let pid = view.read_with(&cx, |view, _| view.shell.unwrap());
        let deadline = Instant::now() + Duration::from_secs(10);
        while pi_rpc::process_cwd(pid).as_ref() != Some(&expected) {
            assert!(Instant::now() < deadline, "the shell never moved");
            std::thread::sleep(Duration::from_millis(20));
        }
        cx.run_until_parked();
        let before = view.read_with(&cx, |view, _| view.shell_cwd());
        cx.update(|window, cx| {
            window.activate_window();
            view.focus_handle(cx).focus(window, cx);
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        cx.run_until_parked();
        let after = view.read_with(&cx, |view, _| view.shell_cwd());
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(before, None, "read before it wrote or was focused");
        assert_eq!(after, Some(expected));
    }

    /// The process a PTY of this computer keeps for its shell is the shell
    /// that reads what is typed: a `cd` typed there moves it. A backend's
    /// shell keeps none (its folders are the backend's).
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_local_ptys_process_is_the_shell_typed_into() {
        use std::borrow::Cow;
        use std::sync::Arc;
        use std::time::{Duration, Instant};

        use rio_vt::event::Msg;
        use rio_vt::event::WindowSize;
        use rio_vt::event::sync::FairMutex;

        let dir = std::env::temp_dir().join(format!("gentle-pty-cwd-{}", std::process::id()));
        let moved = dir.join("moved");
        std::fs::create_dir_all(&moved).unwrap();
        let size = WindowSize {
            rows: 4,
            cols: 20,
            width: 160,
            height: 64,
        };
        let spawn = |backend: Option<Vec<String>>| {
            let (events, _rx) = async_channel::unbounded();
            let listener = Listener {
                events,
                relay: false,
            };
            let term = Crosswords::new(
                CrosswordsSize::new(20, 4),
                CursorShape::Block,
                listener.clone(),
                WindowId::from(0),
                0,
                0,
            );
            let shell = || ("/bin/sh".to_string(), Vec::new());
            let term = Arc::new(FairMutex::new(term));
            super::spawn_pty(&dir, term, listener, size, backend, shell).unwrap()
        };
        let (local, _, pid) = spawn(None);
        let pid = pid.expect("the local shell's process");
        local
            .send(Msg::Input(Cow::Borrowed(b"cd moved\n")))
            .unwrap();
        let expected = moved.canonicalize().unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut found = pi_rpc::process_cwd(pid);
        while found.as_ref() != Some(&expected) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
            found = pi_rpc::process_cwd(pid);
        }
        let backend = vec!["/bin/sh".into(), "-c".into(), "exec sleep 30".into()];
        let (remote, _, none) = spawn(Some(backend));
        let _ = local.send(Msg::Shutdown);
        let _ = remote.send(Msg::Shutdown);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(found, Some(expected));
        assert_eq!(none, None);
    }

    /// What a local shell prints goes through the APC filter too: a Kitty
    /// APC that names a file is dropped before the engine's I/O loop parses
    /// it, and the output around it still arrives.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_local_shell_cannot_make_the_engine_open_a_file() {
        use base64::Engine as _;
        use std::sync::Arc;
        use std::time::{Duration, Instant};

        use rio_vt::event::Msg;
        use rio_vt::event::WindowSize;
        use rio_vt::event::sync::FairMutex;

        let dir = std::env::temp_dir().join(format!("gentle-apc-pty-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("image"), b"abcd").unwrap();
        // Kitty carries the path base64-encoded.
        let path = base64::engine::general_purpose::STANDARD
            .encode(dir.join("image").display().to_string());
        let (events, rx) = async_channel::unbounded();
        let listener = Listener {
            events,
            relay: false,
        };
        let term = Arc::new(FairMutex::new(Crosswords::new(
            CrosswordsSize::new(40, 4),
            CursorShape::Block,
            listener.clone(),
            WindowId::from(0),
            0,
            SCROLLBACK_LINES,
        )));
        let backend = vec![
            "/bin/sh".into(),
            "-c".into(),
            format!("printf '\\033_Gi=1,a=t,t=f,f=32,s=1,v=1;{path}\\033\\\\after'; exec sleep 30"),
        ];
        let (sender, _, _) = super::spawn_pty(
            &dir,
            term.clone(),
            listener,
            WindowSize {
                rows: 4,
                cols: 40,
                width: 320,
                height: 64,
            },
            Some(backend),
            || ("/bin/sh".to_string(), Vec::new()),
        )
        .unwrap();

        // The engine answers the APC before it prints what follows, so the
        // marker being on screen means every answer was already sent.
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut on_screen = false;
        while !(on_screen || Instant::now() > deadline) {
            std::thread::sleep(Duration::from_millis(20));
            on_screen = build_frame(
                &mut term.lock(),
                &mut ImageStore::default(),
                &mut PastedPaths::new(&[], &mut PathSpans::default()),
                None,
                point(px(0.), px(0.)),
                cell(true),
                true,
            )
            .batches
            .iter()
            .any(|batch| batch.text.contains("after"));
        }
        let _ = sender.send(Msg::Shutdown);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(on_screen, "the output after the APC reached the screen");
        let replies: Vec<String> = std::iter::from_fn(|| rx.try_recv().ok())
            .filter_map(|event| match event {
                RioEvent::PtyWrite(_, text) => Some(text),
                _ => None,
            })
            .collect();
        assert!(
            !replies.iter().any(|reply| reply.contains("\x1b_G")),
            "the engine answered the APC: {replies:?}"
        );
    }

    /// Output another machine's shell sends through a relay goes through
    /// the APC filter too: a Kitty APC that names a file of this computer is
    /// dropped, the output after it reaches the screen, and the relay never
    /// receives the engine's answer about the file.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_relayed_shell_cannot_make_the_engine_open_a_file(cx: &mut gpui::TestAppContext) {
        use std::io::{Read as _, Write as _};
        use std::net::{TcpListener, TcpStream};
        use std::time::{Duration, Instant};

        use base64::Engine as _;
        use pi_rpc::remote::{Connection, Stream};

        let dir = std::env::temp_dir().join(format!("gentle-apc-relay-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("image"), b"abcd").unwrap();
        let encode = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);
        let path = encode(dir.join("image").display().to_string().as_bytes());
        let output = format!("\x1b_Gi=1,a=t,t=f,f=32,s=1,v=1;{path}\x1b\\after");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let desktop = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut relay, _) = listener.accept().unwrap();
        let connection = Connection::plain(Stream::Tcp(desktop), "relay".into()).unwrap();
        let (view, mut cx, _, _subscription) = told_view(cx, |window, cx| {
            let terminal = crate::features::remote::RelayTerminal::for_test(connection, "shell");
            super::TerminalView::new_remote("box".into(), "box".into(), terminal, window, cx)
        });
        writeln!(
            relay,
            "{}",
            serde_json::json!({
                "type": "terminal_output", "terminal": "shell", "data": encode(output.as_bytes())
            })
        )
        .unwrap();

        let deadline = Instant::now() + Duration::from_secs(10);
        let mut on_screen = false;
        while !(on_screen || Instant::now() > deadline) {
            cx.run_until_parked();
            on_screen = view.update(&mut cx, |view, _| {
                build_frame(
                    &mut view.term.lock(),
                    &mut ImageStore::default(),
                    &mut PastedPaths::new(&[], &mut PathSpans::default()),
                    None,
                    point(px(0.), px(0.)),
                    cell(true),
                    true,
                )
                .batches
                .iter()
                .any(|batch| batch.text.contains("after"))
            });
            if !on_screen {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        // What the pane sent back, after the engine had every chance to answer.
        relay
            .set_read_timeout(Some(Duration::from_millis(300)))
            .unwrap();
        let mut sent = String::new();
        let mut chunk = [0; 4096];
        while let Ok(read) = relay.read(&mut chunk) {
            sent.push_str(&String::from_utf8_lossy(&chunk[..read]));
        }
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(on_screen, "the output after the APC reached the screen");
        let replies: Vec<String> = sent
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter_map(|message| {
                if message["type"].as_str() == Some("terminal_input") {
                    Some(message["data"].as_str()?.to_owned())
                } else {
                    None
                }
            })
            .filter_map(|data| base64::engine::general_purpose::STANDARD.decode(data).ok())
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
            .collect();
        assert!(
            !replies.iter().any(|reply| reply.contains("\x1b_G")),
            "the engine answered the APC: {replies:?}"
        );
    }

    fn term_with(bytes: &[u8]) -> Crosswords<Listener> {
        term_with_events(bytes).0
    }

    /// The terminal after `bytes` reached it, and the channel the events it
    /// raised still arrive on.
    fn term_with_events(bytes: &[u8]) -> (Crosswords<Listener>, async_channel::Receiver<RioEvent>) {
        let (mut term, events) = events_term();
        Processor::default().advance(&mut term, bytes);
        (term, events)
    }

    /// A terminal as a pane builds it, and the channel the events it
    /// raises arrive on.
    fn events_term() -> (Crosswords<Listener>, async_channel::Receiver<RioEvent>) {
        let (tx, rx) = async_channel::unbounded();
        let mut term = Crosswords::new(
            // Cells of 8 x 16 pixels, as `cell(true)` measures them: an
            // image the shell prints needs the cell's pixels to be placed.
            CrosswordsSize::new_with_dimensions(20, 4, 160, 64, 8, 16),
            DEFAULT_CURSOR,
            Listener {
                events: tx,
                relay: false,
            },
            WindowId::from(0),
            0,
            SCROLLBACK_LINES,
        );
        term.set_grapheme_clustering(false);
        (term, rx)
    }

    /// Hands the image store what the terminal reported, as the view's event
    /// loop does.
    fn receive(events: &async_channel::Receiver<RioEvent>, images: &mut ImageStore) {
        loop {
            match events.try_recv() {
                Ok(RioEvent::UpdateGraphics { queues, .. }) => {
                    // As the view's event loop does, once the conversion ran.
                    let raw = images.update(queues);
                    images.converted(convert(raw))
                }
                Ok(_) => continue,
                Err(_) => break,
            }
        }
    }

    #[test]
    fn relay_terminal_blocks_both_clipboard_events_but_keeps_emulator_replies() {
        for relay in [true, false] {
            let (events, rx) = async_channel::unbounded();
            let mut term = Crosswords::new(
                CrosswordsSize::new(20, 4),
                CursorShape::Block,
                Listener { events, relay },
                WindowId::from(0),
                0,
                0,
            );
            let mut parser = Processor::default();
            for record in [
                b"x\x1b]5".as_slice(),
                b"2;c;SGk=\x07\x1b]52;c;?",
                b"\x07\x1b[",
                b"6n",
            ] {
                parser.advance(&mut term, record);
            }
            let mut stored = Vec::new();
            let mut loaded = 0;
            let mut replies = Vec::new();
            while let Ok(event) = rx.try_recv() {
                match event {
                    RioEvent::ClipboardStore(_, text) => stored.push(text),
                    RioEvent::ClipboardLoad(..) => loaded += 1,
                    RioEvent::PtyWrite(_, text) => replies.push(text),
                    _ => {}
                }
            }
            if relay {
                assert!(stored.is_empty());
                assert_eq!(loaded, 0);
            } else {
                assert_eq!(stored, ["Hi"]);
                assert_eq!(loaded, 1);
            }
            assert_eq!(replies, ["\x1b[1;2R"]);
        }
    }

    /// A terminal fed `records` as a pane's output is (through the APC
    /// filter when `filtered`), then what it answered and the text of its
    /// first row.
    fn fed(records: &[&[u8]], filtered: bool) -> (Vec<String>, String) {
        let (events, rx) = async_channel::unbounded();
        let mut term = Crosswords::new(
            CrosswordsSize::new(20, 4),
            CursorShape::Block,
            Listener {
                events,
                relay: false,
            },
            WindowId::from(0),
            0,
            0,
        );
        let mut parser = Processor::default();
        let mut filter = super::apc::ApcFilter::new();
        for record in records {
            match filtered {
                true => parser.advance(&mut term, &filter.feed(record)),
                false => parser.advance(&mut term, record),
            }
        }
        let replies = std::iter::from_fn(|| rx.try_recv().ok())
            .filter_map(|event| match event {
                RioEvent::PtyWrite(_, text) => Some(text),
                _ => None,
            })
            .collect();
        let frame = build_frame(
            &mut term,
            &mut ImageStore::default(),
            &mut PastedPaths::new(&[], &mut PathSpans::default()),
            None,
            point(px(0.), px(0.)),
            cell(true),
            true,
        );
        let text: String = frame
            .batches
            .iter()
            .filter(|batch| batch.row == 0)
            .map(|batch| batch.text.as_str())
            .collect();
        (replies, text)
    }

    #[test]
    fn a_kitty_apc_that_names_a_file_never_reaches_the_engine() {
        let dir = std::env::temp_dir().join(format!("gentle-apc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("image"), b"abcd").unwrap();
        // Kitty carries a path base64-encoded.
        use base64::Engine as _;
        use std::path::Path;
        let path = |path: &Path| {
            base64::engine::general_purpose::STANDARD.encode(path.display().to_string())
        };
        let existing = format!(
            "\x1b_Gi=1,a=t,t=f,f=32,s=1,v=1;{}\x1b\\",
            path(&dir.join("image"))
        );
        let missing = format!(
            "\x1b_Gi=2,a=t,t=f,f=100;{}\x1b\\",
            path(&dir.join("missing"))
        );
        let shared = format!("\x1b_Gi=3,a=t,t=s,s=1,v=1;{}\x1b\\", path(&dir));
        for apc in [existing.as_str(), missing.as_str()] {
            // Without the filter the engine opens the path and says what it
            // found: that answer is what the filter must keep from it.
            let (unfiltered, _) = fed(&[apc.as_bytes()], false);
            assert!(!unfiltered.is_empty(), "{apc:?}");
        }
        for apc in [existing.as_str(), missing.as_str(), shared.as_str()] {
            let (replies, _) = fed(&[apc.as_bytes()], true);
            assert!(replies.is_empty(), "{apc:?}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_filter_keeps_the_rest_of_the_output_intact() {
        let inline = b"\x1b_Ga=t,t=d,i=31,f=1,s=1,v=1;QQ==\x1b\\";
        let records: &[&[u8]] = &[
            b"be",
            b"fore\x1b_Ga=t,t=f,f=1",
            b"00;x\x1b\\aft",
            inline,
            b"er\x1b[6n",
        ];
        let without: &[&[u8]] = &[b"be", b"fore", b"aft", inline, b"er\x1b[6n"];
        assert_eq!(fed(records, true), fed(without, false));
        let (_, line) = fed(records, true);
        assert_eq!(line, "beforeafter");
    }

    /// The engine drops the C0 bytes it ignores inside an APC before reading
    /// the keys, and the last `t=` wins: `t\x01=f` is `t=f` to it. An APC
    /// whose file-naming key hides behind such a byte is dropped like any
    /// other.
    #[test]
    fn a_file_key_hidden_behind_a_c0_byte_never_reaches_the_engine() {
        use base64::Engine as _;
        let dir = std::env::temp_dir().join(format!("gentle-apc-c0-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("image"), b"abcd").unwrap();
        let path = base64::engine::general_purpose::STANDARD
            .encode(dir.join("image").display().to_string());
        let mut alone = true;
        for control in [
            "a=t,t=d,t\x01=f,f=32,s=1,v=1",
            "a=t,t=d,\x1ft=f,f=32,s=1,v=1",
            "a=t,t=d,t\x02=t,f=32,s=1,v=1",
            "a=t,t=d,t\x1f=s,s=1,v=1",
            "a=t\x01,t=f,f=32,s=1,v=1",
        ] {
            let apc = format!("\x1b_Gi=1,{control};{path}\x1b\\");
            if alone {
                // Alone, the engine opens the file and answers.
                let (unfiltered, _) = fed(&[apc.as_bytes()], false);
                assert!(!unfiltered.is_empty(), "{control:?}");
                alone = false;
            }
            let (replies, _) = fed(&[apc.as_bytes()], true);
            assert!(replies.is_empty(), "{control:?}: {replies:?}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// An inline APC is kept however its keys are written: `t=d` first,
    /// or left out (the Kitty protocol's default medium is inline).
    #[test]
    fn an_inline_apc_is_kept_however_its_keys_are_written() {
        for apc in [
            &b"\x1b_Gt=d,a=T,i=31,f=32,s=1,v=1;AAAA\x1b\\"[..],
            &b"\x1b_Ga=T,i=31,f=32,s=1,v=1;AAAA\x1b\\"[..],
        ] {
            let (unfiltered, _) = fed(&[apc], false);
            assert!(!unfiltered.is_empty());
            assert_eq!(fed(&[apc], true), fed(&[apc], false));
        }
    }

    fn cell(monospace: bool) -> CellMetrics {
        CellMetrics {
            size: size(px(8.), px(16.)),
            monospace,
        }
    }

    #[test]
    fn frame_batches_keep_glyphs_on_the_grid() {
        let mut term = term_with("\x1b[4mab\x1b[0m  cd 日x\r\n\x1b[41m  \x1b[0m".as_bytes());
        let frame = build_frame(
            &mut term,
            &mut ImageStore::default(),
            &mut PastedPaths::new(&[], &mut PathSpans::default()),
            None,
            point(px(0.), px(0.)),
            cell(true),
            true,
        );
        let batches: Vec<_> = frame
            .batches
            .iter()
            .map(|b| (b.row, b.col, b.text.as_str()))
            .collect();
        assert_eq!(batches, vec![(0, 0, "ab  cd"), (0, 7, "日"), (0, 9, "x")]);
        // Underline stops at the glyphs; the gap is a plain run.
        let first = &frame.batches[0].runs;
        assert_eq!(first.iter().map(|r| r.len).collect::<Vec<_>>(), vec![2, 4]);
        assert!(first[0].underline.is_some() && first[1].underline.is_none());
        // One merged red background quad on row 1, two cells wide.
        assert_eq!(frame.backgrounds.len(), 1);
        let (bounds, _) = frame.backgrounds[0];
        assert_eq!((bounds.origin.y, bounds.size.width), (px(16.), px(16.)));
        // Cursor sits after the background on row 1.
        let cursor = frame.cursor.expect("cursor");
        assert_eq!(cursor.bounds.origin, point(px(16.), px(16.)));
    }

    #[test]
    fn proportional_font_paints_each_glyph_on_its_cell() {
        let mut term = term_with("\x1b[4mab\x1b[0m  cd 日x\r\n\x1b[41m  \x1b[0m".as_bytes());
        let frame = build_frame(
            &mut term,
            &mut ImageStore::default(),
            &mut PastedPaths::new(&[], &mut PathSpans::default()),
            None,
            point(px(0.), px(0.)),
            cell(false),
            true,
        );
        let batches: Vec<_> = frame
            .batches
            .iter()
            .map(|b| (b.row, b.col, b.text.as_str(), frame.batch_origin(b).x))
            .collect();
        assert_eq!(
            batches,
            vec![
                (0, 0, "a", px(0.)),
                (0, 1, "b", px(8.)),
                (0, 4, "c", px(32.)),
                (0, 5, "d", px(40.)),
                (0, 7, "日", px(56.)),
                (0, 9, "x", px(72.)),
            ]
        );
        // The gaps between glyphs aren't painted as text, so never underlined.
        assert!(
            frame.batches[..2]
                .iter()
                .all(|b| b.runs.len() == 1 && b.runs[0].len == 1 && b.runs[0].underline.is_some())
        );
        // Backgrounds and the cursor stay on the grid as with a monospace font.
        assert_eq!(frame.backgrounds.len(), 1);
        let cursor = frame.cursor.expect("cursor");
        assert_eq!(cursor.bounds.origin, point(px(16.), px(16.)));
    }

    #[test]
    fn box_drawing_is_painted_by_the_terminal_and_text_stays_on_the_grid() {
        let mut term = term_with("╭─╮\r\n│a│\r\n\x1b[4m─\x1b[0m═".as_bytes());
        let frame = build_frame(
            &mut term,
            &mut ImageStore::default(),
            &mut PastedPaths::new(&[], &mut PathSpans::default()),
            None,
            point(px(0.), px(0.)),
            cell(true),
            true,
        );
        let boxes: Vec<_> = frame.boxes.iter().map(|b| (b.0, b.1, b.2)).collect();
        assert_eq!(
            boxes,
            vec![
                (0, 0, '╭'),
                (0, 1, '─'),
                (0, 2, '╮'),
                (1, 0, '│'),
                (1, 2, '│'),
            ]
        );
        // An underlined line keeps the font; the double line is a shape here.
        let batches: Vec<_> = frame
            .batches
            .iter()
            .map(|b| (b.row, b.col, b.text.as_str()))
            .collect();
        assert_eq!(batches, vec![(1, 1, "a"), (2, 0, "─")]);
        assert_eq!(frame.shapes.len(), 1);
    }

    #[test]
    fn monospace_needs_every_probe_to_match_the_cell() {
        assert!(same_advance(px(8.4), &[px(8.4), px(8.4), px(8.4)]));
        assert!(same_advance(px(8.4), &[px(8.401), px(8.399), px(8.4)]));
        assert!(!same_advance(px(9.), &[px(3.), px(11.), px(3.5)]));
        assert!(!same_advance(px(8.4), &[px(8.4), px(9.), px(8.4)]));
    }

    #[test]
    fn windows_argv_quotes_like_the_c_runtime() {
        // <q> is a quote and <bs> a backslash.
        let (q, bs) = ('"', BACKSLASH);
        let inputs = [
            "wsl.exe".to_string(),
            "cd ~/my dir".to_string(),
            format!("a{q}b"),
            format!("C:{bs}dir with space{bs}"),
            String::new(),
        ];
        let show = |args: &[String]| -> Vec<String> {
            windows_argv(args)
                .into_iter()
                .map(|arg| arg.replace(bs, "<bs>").replace(q, "<q>"))
                .collect()
        };
        assert_eq!(
            show(&inputs),
            [
                "wsl.exe".to_string(),
                "<q>cd ~/my dir<q>".to_string(),
                "a<bs><q>b".to_string(),
                "<q>C:<bs>dir with space<bs><bs><q>".to_string(),
                "<q><q>".to_string(),
            ]
        );
    }

    /// A Kitty graphics command carrying a `width` x `height` red RGBA image
    /// placed at the cursor (`a=T`), built without escape literals.
    fn kitty_image(image_id: u32, width: usize, height: usize) -> Vec<u8> {
        use base64::Engine as _;
        let (escape, backslash) = (char::from(27), char::from(92));
        let mut pixels = Vec::new();
        for _ in 0..width * height {
            pixels.extend([255, 0, 0, 255]);
        }
        let data = base64::engine::general_purpose::STANDARD.encode(pixels);
        format!("{escape}_Gf=32,s={width},v={height},a=T,i={image_id};{data}{escape}{backslash}")
            .into_bytes()
    }

    /// A transparent `size` x `size` PNG.
    pub(super) fn png_bytes(size: usize) -> Vec<u8> {
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_raw(size as u32, size as u32, vec![0; 4 * size * size])
            .unwrap()
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        png.into_inner()
    }

    /// An iTerm2 inline image (`OSC 1337 File=inline=1`) carrying a
    /// `size` x `size` transparent PNG.
    fn iterm_image(size: usize) -> Vec<u8> {
        use base64::Engine as _;
        let (escape, bell) = (char::from(27), char::from(7));
        let data = base64::engine::general_purpose::STANDARD.encode(png_bytes(size));
        format!("{escape}]1337;File=inline=1:{data}{bell}").into_bytes()
    }

    /// A Kitty Unicode-placeholder image: the image transmitted with `a=t`,
    /// placed with `a=p,U=1`, then two placeholder cells whose foreground
    /// color encodes the image id.
    fn kitty_placeholder_image(image_id: u32, width: usize, height: usize) -> Vec<u8> {
        use base64::Engine as _;
        let rgb = id_to_rgb(image_id);
        let (escape, backslash) = (char::from(27), char::from(92));
        let mut pixels = Vec::new();
        for _ in 0..width * height {
            pixels.extend([255, 0, 0, 255]);
        }
        let data = base64::engine::general_purpose::STANDARD.encode(pixels);
        let transmit = format!(
            "{escape}_Gf=32,s={width},v={height},a=t,i={image_id};{data}{escape}{backslash}"
        );
        let place = format!("{escape}_Ga=p,U=1,i={image_id}{escape}{backslash}");
        let cells = format!(
            "{escape}[38;2;{};{};{}m{}{}{escape}[0m",
            rgb.r,
            rgb.g,
            rgb.b,
            encode_placeholder(0, 0, None),
            encode_placeholder(0, 1, None),
        );
        format!("{transmit}{place}{cells}").into_bytes()
    }

    #[test]
    fn placeholder_cells_paint_their_image_and_no_glyph() {
        let (mut term, events) = term_with_events(&kitty_placeholder_image(7, 2, 2));
        let mut images = ImageStore::default();
        receive(&events, &mut images);
        let frame = build_frame(
            &mut term,
            &mut images,
            &mut PastedPaths::new(&[], &mut PathSpans::default()),
            None,
            point(px(0.), px(0.)),
            cell(true),
            true,
        );
        assert_eq!(frame.images.len(), 1);
        assert_eq!(frame.images[0].layer, ImageLayer::BelowText);
        // A 2 x 2 image in a one-cell box (8 x 16): scaled to 8 x 8 and
        // centered in the box.
        assert_eq!(
            frame.images[0].visible,
            Bounds::new(point(px(0.), px(4.)), size(px(8.), px(8.)))
        );
        assert!(
            frame
                .batches
                .iter()
                .all(|batch| !batch.text.contains(KITTY_PLACEHOLDER))
        );
    }

    #[test]
    fn decoded_images_reach_the_frame_by_their_keys() {
        let (mut term, events) = term_with_events(&kitty_image(7, 2, 2));
        let mut images = ImageStore::default();
        receive(&events, &mut images);
        let frame = build_frame(
            &mut term,
            &mut images,
            &mut PastedPaths::new(&[], &mut PathSpans::default()),
            None,
            point(px(0.), px(0.)),
            cell(true),
            true,
        );
        assert_eq!(frame.images.len(), 1);
        assert_eq!(
            frame.images[0].visible,
            Bounds::new(point(px(0.), px(0.)), size(px(2.), px(2.)))
        );
        assert_eq!(frame.images[0].layer, ImageLayer::AboveText);
        assert!(frame.freed.is_empty());
        // A removed image isn't painted, and its texture is freed.
        images.update(UpdateQueues {
            pending: Vec::new(),
            pending_images: Vec::new(),
            remove_queue: vec![7],
        });
        let frame = build_frame(
            &mut term,
            &mut images,
            &mut PastedPaths::new(&[], &mut PathSpans::default()),
            None,
            point(px(0.), px(0.)),
            cell(true),
            true,
        );
        assert!(frame.images.is_empty());
        assert_eq!(frame.freed.len(), 1);
    }

    /// The APC filter sits before the parser on both of a pane's output
    /// paths: an inline Kitty image still reaches the frame through it,
    /// whatever size the output records have.
    #[test]
    fn an_inline_image_reaches_the_frame_through_the_apc_filter() {
        // Where each image lands and in which layer, as a frame paints it.
        let painted = |term: &mut Crosswords<Listener>, images: &mut ImageStore| {
            build_frame(
                term,
                images,
                &mut PastedPaths::new(&[], &mut PathSpans::default()),
                None,
                point(px(0.), px(0.)),
                cell(true),
                true,
            )
            .images
            .iter()
            .map(|image| (image.visible, image.layer))
            .collect::<Vec<_>>()
        };
        let bytes = kitty_placeholder_image(7, 2, 2);
        let (mut plain, plain_events) = term_with_events(&bytes);
        let mut plain_images = ImageStore::default();
        receive(&plain_events, &mut plain_images);
        let expected = painted(&mut plain, &mut plain_images);
        assert_eq!(expected.len(), 1);

        // The same output in small records, through the filter.
        let (mut term, events) = events_term();
        let mut parser = Processor::default();
        let mut filter = super::apc::ApcFilter::new();
        for record in bytes.chunks(7) {
            parser.advance(&mut term, &filter.feed(record));
        }
        let mut images = ImageStore::default();
        receive(&events, &mut images);
        assert_eq!(painted(&mut term, &mut images), expected);
    }

    /// The engine takes images up to 10000 x 10000, and the pane converts
    /// only those under the cap: one over it is left unconverted, from the
    /// engine or from the clipboard.
    #[test]
    fn an_image_over_the_cap_is_not_converted() {
        assert!(within_image_cap(MAX_IMAGE_SIDE, MAX_IMAGE_SIDE));
        assert!(!within_image_cap(MAX_IMAGE_SIDE + 1, 1));
        assert!(!within_image_cap(1, MAX_IMAGE_SIDE + 1));

        let (_term, events) = term_with_events(&kitty_image(9, MAX_IMAGE_SIDE + 1, 1));
        let mut images = ImageStore::default();
        receive(&events, &mut images);
        assert!(images.images.is_empty(), "converted from the engine");

        let mut wide = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_raw(
            u32::try_from(MAX_IMAGE_SIDE + 1).unwrap(),
            1,
            vec![0; 4 * (MAX_IMAGE_SIDE + 1)],
        )
        .unwrap()
        .write_to(&mut wide, image::ImageFormat::Png)
        .unwrap();
        assert!(as_png(wide.get_ref()).is_none(), "saved from the clipboard");
    }

    #[test]
    fn iterm2_images_paint_under_the_text() {
        let (mut term, events) = term_with_events(&iterm_image(2));
        let mut images = ImageStore::default();
        receive(&events, &mut images);
        assert_eq!(images.images.len(), 1);
        let frame = build_frame(
            &mut term,
            &mut images,
            &mut PastedPaths::new(&[], &mut PathSpans::default()),
            None,
            point(px(0.), px(0.)),
            cell(true),
            true,
        );
        assert_eq!(frame.images.len(), 1);
        assert_eq!(frame.images[0].layer, ImageLayer::BelowText);
        assert_eq!(
            frame.images[0].visible,
            Bounds::new(point(px(0.), px(0.)), size(px(2.), px(2.)))
        );
    }

    /// The replies the terminal sent for `bytes`, as the view writes them
    /// to the shell.
    fn replies_to(bytes: &[u8]) -> Vec<String> {
        let (_term, events) = term_with_events(bytes);
        let mut replies = Vec::new();
        loop {
            match events.try_recv() {
                Ok(RioEvent::PtyWrite(_, text)) => replies.push(text),
                Ok(_) => continue,
                Err(_) => break,
            }
        }
        replies
    }

    /// Image tools ask before they send pictures (chafa, timg and img2sixel
    /// need sixel; `kitten icat`, viu and yazi ask the Kitty protocol): the
    /// engine answers them itself, which is why the pane keeps its usual
    /// `TERM` and `TERM_PROGRAM`.
    #[test]
    fn image_tools_are_answered_as_a_graphics_terminal() {
        let (escape, backslash) = (char::from(27), char::from(92));
        // Primary device attributes: sixel is attribute 4.
        assert_eq!(
            replies_to(format!("{escape}[c").as_bytes()),
            [format!("{escape}[?62;4;6;22;52c")]
        );
        // The Kitty graphics query, asked by `kitten icat` and viu.
        assert_eq!(
            replies_to(
                format!("{escape}_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA{escape}{backslash}").as_bytes()
            ),
            [format!("{escape}_Gi=31;OK{escape}{backslash}")]
        );
        // The terminal's capabilities, as timg asks for them: kitty's.
        assert_eq!(
            replies_to(format!("{escape}P+q544b{escape}{backslash}").as_bytes()),
            [format!("{escape}P1+r544B=796573{escape}{backslash}")]
        );
        // The version names Rio, which yazi reads to pick its protocol; the
        // number is the engine's, so only the shape is pinned.
        let version = replies_to(format!("{escape}[>q").as_bytes());
        assert_eq!(version.len(), 1, "{version:?}");
        assert!(
            version[0].starts_with(&format!("{escape}P>|Rio "))
                && version[0].ends_with(&format!("{escape}{backslash}")),
            "{}",
            version[0]
        );
    }

    /// A pasted image whose file is `path`, with a 2 x 2 picture.
    fn pasted(path: &str) -> PastedImage {
        PastedImage {
            path: path.to_string(),
            image: DecodedImage {
                image: render_image(2, 2, &[0; 16]).unwrap(),
                width: 2,
                height: 2,
            },
        }
    }

    /// A pasted image's path as the visible rows show it: every place it
    /// occurs, with the cells each run of it takes, across a soft wrap too.
    #[test]
    fn a_pasted_path_is_found_in_the_cells_it_runs_through() {
        // 29 characters.
        let path = "/tmp/gentle-shell-image-1.png";
        let wide = term_with(format!("日{path}").as_bytes());
        // After the two-cell glyph, 18 cells fit on the first row, 11 wrap.
        assert_eq!(
            path_spans(&wide.visible_rows(), &[pasted(path)]),
            [PathSpan {
                image: 0,
                parts: vec![(0, 2, 18), (1, 0, 11)],
            }]
        );
        // On the 20-wide terminal: 16 cells on the first row, then 13.
        let wrapped = term_with(format!("abcd{path}").as_bytes());
        assert_eq!(
            path_spans(&wrapped.visible_rows(), &[pasted(path)]),
            [PathSpan {
                image: 0,
                parts: vec![(0, 4, 16), (1, 0, 13)],
            }]
        );
        // A longer name the path starts is still the path, as when the shell
        // echoes it before more of the command; a path the rows only partly
        // show is not a hit.
        assert_eq!(
            path_spans(
                &term_with(b"cat /tmp/gentle-shell-image-1.png | x").visible_rows(),
                &[pasted(path)]
            )
            .len(),
            1
        );
        assert!(
            path_spans(
                &term_with(b"/tmp/gentle-shell-image-1.pn").visible_rows(),
                &[pasted(path)]
            )
            .is_empty()
        );
    }

    /// A pasted path stays plain text — the frame built with the pasted image
    /// has the text, backgrounds and engine images of the frame built without
    /// it — and is hovered over the run of its cells, from the pane's origin.
    #[test]
    fn a_pasted_path_stays_plain_text_and_is_hovered_over_its_cells() {
        let path = "/tmp/gentle-shell-image-1.png";
        let frame_of = |pasted: &[PastedImage]| {
            build_frame(
                &mut term_with(format!("cat {path} | x").as_bytes()),
                &mut ImageStore::default(),
                &mut PastedPaths::new(pasted, &mut PathSpans::default()),
                None,
                point(px(10.), px(20.)),
                cell(true),
                true,
            )
        };
        let text = |frame: &Frame| {
            frame
                .batches
                .iter()
                .map(|batch| (batch.row, batch.col, batch.text.to_string()))
                .collect::<Vec<_>>()
        };
        let plain = frame_of(&[]);
        let frame = frame_of(&[pasted(path)]);
        assert_eq!(text(&frame), text(&plain));
        let rows: String = text(&plain)
            .iter()
            .map(|(_, _, text)| text.as_str())
            .collect();
        assert_eq!(rows, format!("cat {path} | x"));
        assert!(frame.backgrounds.is_empty() && frame.images.is_empty());
        assert!(plain.paths.is_empty() && plain.path_bounds.is_empty());
        assert_eq!(frame.paths.len(), 1);
        assert_eq!(frame.paths[0].index, 0);
        // The 20-wide test terminal: `cat ` then 16 cells of the path on row 0,
        // the path's last 13 cells wrapped onto row 1.
        assert_eq!(
            frame.path_bounds,
            vec![
                (
                    Bounds::new(point(px(42.), px(20.)), size(px(128.), px(16.))),
                    0,
                ),
                (
                    Bounds::new(point(px(10.), px(36.)), size(px(104.), px(16.))),
                    0,
                ),
            ]
        );
    }

    /// A path that soft-wraps is hovered on each of its rows: the pointer
    /// rests on the second line of a path as on its first.
    #[test]
    fn the_wrapped_rest_of_a_pasted_path_is_hovered_too() {
        let path = "/tmp/gentle-shell-image-1.png";
        let frame = build_frame(
            &mut term_with(format!("abcd{path}").as_bytes()),
            &mut ImageStore::default(),
            &mut PastedPaths::new(&[pasted(path)], &mut PathSpans::default()),
            None,
            point(px(0.), px(0.)),
            cell(true),
            true,
        );
        assert_eq!(
            frame.path_bounds,
            vec![
                (
                    Bounds::new(point(px(32.), px(0.)), size(px(128.), px(16.))),
                    0,
                ),
                (
                    Bounds::new(point(px(0.), px(16.)), size(px(104.), px(16.))),
                    0,
                ),
            ]
        );
    }

    /// A wide character in a pasted path takes both its cells: the hitbox
    /// runs over the second one too.
    #[test]
    fn a_wide_character_in_a_pasted_path_takes_both_its_cells() {
        let path = "/tmp/日.png";
        // 10 characters in 11 cells.
        assert_eq!(
            path_spans(&term_with(path.as_bytes()).visible_rows(), &[pasted(path)]),
            [PathSpan {
                image: 0,
                parts: vec![(0, 0, 11)],
            }]
        );
    }

    /// The pasted paths are looked for in the rows once per change of the
    /// rows or of the paths, not on every frame: the spans found are the
    /// same until then.
    #[test]
    fn the_spans_of_the_pasted_paths_are_looked_for_again_only_when_the_rows_change() {
        let mut spans = PathSpans::default();
        let path = "/tmp/a.png";
        let images = [pasted(path)];
        let rows = term_with(b"cat /tmp/a.png").visible_rows();
        let first = spans.get(&rows, &images);
        assert_eq!(
            first,
            [PathSpan {
                image: 0,
                parts: vec![(0, 4, 10)],
            }]
        );
        let same_rows = term_with(b"cat /tmp/a.png").visible_rows();
        assert!(
            std::ptr::eq(first, spans.get(&same_rows, &images)),
            "the same rows and paths are not looked for again"
        );
        let scrolled = term_with(b"\n\ncat /tmp/a.png").visible_rows();
        assert_eq!(
            spans.get(&scrolled, &images),
            [PathSpan {
                image: 0,
                parts: vec![(2, 4, 10)],
            }],
            "the path moved down two rows"
        );
        assert!(
            spans.get(&scrolled, &[pasted("/tmp/b.png")]).is_empty(),
            "another pasted path is looked for"
        );
    }

    /// The wheel scrolls back through history and input returns to the
    /// prompt, as the pane always did with its 10 000 lines of scrollback.
    #[test]
    fn the_wheel_scrolls_back_through_history() {
        let (cr, lf) = (char::from(13), char::from(10));
        let mut lines = String::new();
        for n in 0..10 {
            lines.push_str(&n.to_string());
            lines.push(cr);
            lines.push(lf);
        }
        let mut term = term_with(lines.as_bytes());
        assert_eq!(term.display_offset(), 0);
        assert_eq!(
            term.history_size(),
            7,
            "the ten lines and the blank one after them leave seven above the screen"
        );
        // Three rows up: the last three lines of history come into view, so
        // the first row shows the line before the screen's.
        term.scroll_display(Scroll::Delta(3));
        assert_eq!(term.display_offset(), 3);
        let mut images = ImageStore::default();
        let frame = build_frame(
            &mut term,
            &mut images,
            &mut PastedPaths::new(&[], &mut PathSpans::default()),
            None,
            point(px(0.), px(0.)),
            cell(true),
            true,
        );
        let first = frame
            .batches
            .iter()
            .find(|batch| batch.row == 0)
            .expect("the first row has text");
        assert_eq!(first.text, "4");
        // Input jumps back to the prompt; below the screen it stays put.
        term.scroll_display(Scroll::Bottom);
        assert_eq!(term.display_offset(), 0);
        term.scroll_display(Scroll::Delta(-2));
        assert_eq!(term.display_offset(), 0);
    }

    /// The pane's cursor is a thin line by default, as the user asked; a
    /// program's own choice still applies.
    #[test]
    fn the_default_cursor_is_a_thin_line() {
        assert_eq!(term_with(b"").cursor().content, CursorShape::Beam);
        assert_eq!(
            term_with(&[char::from(27) as u8, b'[', b'2', b' ', b'q'])
                .cursor()
                .content,
            CursorShape::Block
        );
    }

    /// The box-drawing lines #680 leaves to the font (dashed, double and
    /// diagonal) and the Block Elements are drawn as shapes too, never as
    /// the font's short glyphs: a TUI's quote bar (`▎`) joins like its borders.
    #[test]
    fn the_lines_left_to_the_font_and_block_elements_are_drawn_as_shapes() {
        let mut term = term_with("┄═╱▎x".as_bytes());
        let mut images = ImageStore::default();
        let frame = build_frame(
            &mut term,
            &mut images,
            &mut PastedPaths::new(&[], &mut PathSpans::default()),
            None,
            point(px(0.), px(0.)),
            cell(true),
            true,
        );
        assert_eq!(frame.shapes.len(), 4);
        assert!(frame.boxes.is_empty(), "none of these is #680's");
        assert!(
            frame.batches.iter().all(|batch| batch.text == "x"),
            "only the letter is text"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn utf8_locale_fallback_only_when_no_locale_is_set() {
        let empty = Some(std::ffi::OsStr::new(""));
        let utf8 = Some(std::ffi::OsStr::new("es_ES.UTF-8"));
        assert!(super::needs_utf8_locale(None, None, None));
        assert!(super::needs_utf8_locale(empty, None, empty));
        assert!(!super::needs_utf8_locale(utf8, None, None));
        assert!(!super::needs_utf8_locale(None, utf8, None));
        assert!(!super::needs_utf8_locale(None, None, utf8));
    }

    #[test]
    fn mouse_positions_map_to_clamped_cells() {
        let geometry = Geometry {
            origin: point(px(10.), px(10.)),
            cell: size(px(8.), px(17.)),
            columns: 80,
            lines: 24,
            mode: rio_vt::crosswords::Mode::empty(),
            offset: 0,
            last_mouse_cell: None,
            engine_size: None,
        };
        assert!(matches!(
            geometry.cell_at(point(px(10.), px(10.))),
            (0, 0, Side::Left)
        ));
        assert!(matches!(
            geometry.cell_at(point(px(10. + 8. * 3. + 6.), px(10. + 17. * 2.))),
            (2, 3, Side::Right)
        ));
        assert!(matches!(
            geometry.cell_at(point(px(5000.), px(5000.))),
            (23, 79, Side::Right)
        ));
        assert!(matches!(
            geometry.cell_at(point(px(0.), px(0.))),
            (0, 0, Side::Left)
        ));
    }

    /// A font or zoom change that keeps the counts of columns and lines
    /// still reaches the engine: it sizes images with the cell's pixels.
    #[test]
    fn a_cell_size_change_with_the_same_counts_reaches_the_engine() {
        let (mut term, _events) = events_term();
        let mut geometry = Geometry {
            origin: point(px(0.), px(0.)),
            cell: size(px(8.), px(16.)),
            columns: 20,
            lines: 4,
            mode: rio_vt::crosswords::Mode::empty(),
            offset: 0,
            last_mouse_cell: None,
            engine_size: None,
        };
        assert!(!geometry.sync(20, 4, &mut term), "nothing changed");
        geometry.cell = size(px(10.), px(20.));
        assert!(!geometry.sync(20, 4, &mut term), "the PTY keeps its counts");
        assert_eq!(term.graphics.cell_width, 10.);
        assert_eq!(term.graphics.cell_height, 20.);
        assert_eq!(term.columns(), 20);
        assert_eq!(term.screen_lines(), 4);
        assert!(geometry.sync(40, 8, &mut term), "new counts");
    }

    /// Output a relayed shell sends while mode 2026 holds the frame is
    /// parsed but not presented, as on the PTY path, until the update ends
    /// or its deadline passes.
    #[test]
    fn relay_output_is_held_while_a_sync_update_is_pending() {
        let (mut term, _events) = events_term();
        let (mut parser, mut filter) = (Processor::default(), apc::ApcFilter::new());
        assert!(relay_output(&mut term, &mut parser, &mut filter, b"before"));
        assert!(
            !relay_output(&mut term, &mut parser, &mut filter, b"\x1b[?2026hhalf"),
            "held while the update is pending"
        );
        assert!(term.synchronized_output(), "the output was parsed");
        assert!(!relay_output(&mut term, &mut parser, &mut filter, b" way"));
        assert!(relay_output(
            &mut term,
            &mut parser,
            &mut filter,
            b" done\x1b[?2026l"
        ));
        assert!(!term.synchronized_output());
        // The terminal's deadline ends the hold as the update's end does.
        assert!(!relay_output(
            &mut term,
            &mut parser,
            &mut filter,
            b"\x1b[?2026hmore"
        ));
        term.end_sync_update();
        assert!(relay_output(&mut term, &mut parser, &mut filter, b" late"));
    }

    /// The folder a pane was opened in reaches its title natively on Unix:
    /// one whose name is not UTF-8 is shown lossily, the only conversion,
    /// at the display.
    #[cfg(unix)]
    #[gpui::test]
    fn a_working_directory_that_is_not_utf8_titles_lossily(cx: &mut gpui::TestAppContext) {
        use std::os::unix::ffi::OsStrExt as _;

        let cwd = std::env::temp_dir().join(std::ffi::OsStr::from_bytes(&[0xff]));
        let (view, _cx) = cx.add_window_view(|window, cx| {
            super::TerminalView::with_shell(cwd.clone(), waiting_shell, window, cx)
        });
        let title = cx.update(|cx| {
            let view = view.read(cx);
            assert_eq!(view.cwd.as_deref(), Some(cwd.as_path()));
            view.title()
        });
        let leaf = char::REPLACEMENT_CHARACTER.to_string();
        let user = std::env::var("USER")
            .or_else(|_| std::env::var("USERNAME"))
            .unwrap_or_default();
        let expected = if user.is_empty() {
            leaf
        } else {
            format!("{user}@{leaf}")
        };
        assert_eq!(title, gpui_kit::SharedString::from(expected));
    }
}

#[cfg(all(test, unix))]
mod pane_tests {
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    use gpui_kit::AppContext as _;
    #[cfg(target_os = "macos")]
    use gpui_kit::ClipboardItem;
    use gpui_kit::{
        Entity, Focusable as _, IntoElement, Modifiers, MouseButton, ParentElement as _, Render,
        Styled as _, TestAppContext, VisualTestContext, Window, component::h_flex, div, point, px,
    };

    use super::TerminalView;
    use crate::features::files::FileTreeView;

    /// Where the shell says the helper is ready, and what the helper got.
    const READY: &str = "dropped-ready";
    const DROPPED: &str = "dropped-path";

    /// A scratch folder holding `my report.pdf` and a `notes` folder: the
    /// tree's root and the pane's, as in a workspace.
    fn folder() -> PathBuf {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("gs-terminal-drop-{}-{n}", std::process::id()));
        std::fs::create_dir_all(dir.join("notes")).unwrap();
        std::fs::write(dir.join("my report.pdf"), b"%PDF-1.7").unwrap();
        dir
    }

    /// The pane beside the tree its rows are dragged from.
    struct Host {
        tree: Entity<FileTreeView>,
        terminal: Entity<TerminalView>,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut gpui_kit::Context<Self>) -> impl IntoElement {
            h_flex()
                .size_full()
                .child(div().w(px(240.)).h_full().child(self.tree.clone()))
                .child(div().flex_1().h_full().child(self.terminal.clone()))
        }
    }

    fn host(cx: &mut TestAppContext, root: PathBuf) -> (Entity<Host>, &mut VisualTestContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
            crate::features::files::init(cx);
        });
        cx.add_window_view(|window, cx| {
            let tree = cx.new(|cx| FileTreeView::new(root.clone(), window, cx));
            let terminal = cx.new(|cx| TerminalView::new(root, window, cx));
            Host { tree, terminal }
        })
    }

    fn bounds(
        cx: &mut VisualTestContext,
        selector: &'static str,
    ) -> gpui_kit::Bounds<gpui_kit::Pixels> {
        cx.run_until_parked();
        cx.debug_bounds(selector)
            .unwrap_or_else(|| panic!("nothing drawn as {selector}"))
    }

    /// Drag the row drawn as `from` onto the pane, in steps, and let go there.
    fn drag(cx: &mut VisualTestContext, from: &'static str) {
        let start = bounds(cx, from).center();
        let to = bounds(cx, "terminal-input").center();
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
        for step in 1..=6 {
            let t = step as f32 / 6.;
            let at = point(
                start.x + (to.x - start.x) * t,
                start.y + (to.y - start.y) * t,
            );
            cx.simulate_mouse_move(at, Some(MouseButton::Left), Modifiers::none());
            cx.run_until_parked();
        }
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
    }

    /// Waits for the shell to write `expected` into the marker file of the
    /// scratch folder, `$TMPDIR` for the shell too.
    fn wait_for(marker: &str, expected: &str) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let actual = std::fs::read_to_string(std::env::temp_dir().join(marker));
            if actual.as_deref().ok() == Some(expected) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "{marker}: expected {expected:?}, got {actual:?}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// A row dragged from the Files panel onto the pane types its path at
    /// the prompt, quoted so the shell reads it as one word (the name has a
    /// space), a folder's like a file's, and gives the pane the focus. In
    /// its own process with a plain bash, since the pane spawns the login
    /// shell.
    #[gpui::test]
    fn a_row_dropped_on_the_pane_types_its_path(cx: &mut TestAppContext) {
        use crate::features::workspace::isolated_with_shell;
        if isolated_with_shell(
            "features::terminal::pane_tests::a_row_dropped_on_the_pane_types_its_path",
            true,
        ) {
            return;
        }
        cx.executor().allow_parking();
        let dir = folder();
        let (host, cx) = host(cx, dir.clone());
        // `record` writes how many words it got and the first one; it says
        // when it is defined.
        std::fs::write(
            std::env::temp_dir().join("record.sh"),
            r#"record() { printf '%s|%s' "$#" "$1" > "$TMPDIR/dropped-path"; }
printf ok > "$TMPDIR/dropped-ready"
"#,
        )
        .unwrap();
        let at = bounds(cx, "terminal-input").center();
        cx.simulate_click(at, Modifiers::none());
        cx.run_until_parked();
        cx.simulate_input("source $TMPDIR/record.sh");
        cx.simulate_keystrokes("enter");
        wait_for(READY, "ok");

        cx.simulate_input("record ");
        drag(cx, "file-tree-row-my report.pdf");
        let focus = host.read_with(cx, |host, cx| host.terminal.read(cx).focus_handle(cx));
        assert!(
            cx.update(|window, _| focus.is_focused(window)),
            "the drop gives the pane the focus"
        );
        cx.simulate_keystrokes("enter");
        wait_for(
            DROPPED,
            &format!("1|{}", dir.join("my report.pdf").display()),
        );

        cx.simulate_input("record ");
        drag(cx, "file-tree-row-notes");
        cx.simulate_keystrokes("enter");
        wait_for(DROPPED, &format!("1|{}", dir.join("notes").display()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// ⌘V is the program’s own Ctrl+V while a full-screen program runs (the
    /// alternate screen) and didn’t ask to take pastes itself; one that
    /// asked (bracketed paste), and a plain prompt, get the pane’s paste.
    #[cfg(target_os = "macos")]
    #[test]
    fn cmd_v_is_ctrl_v_only_in_a_full_screen_program() {
        use super::paste_sends_ctrl_v;

        assert!(paste_sends_ctrl_v(true, false));
        assert!(!paste_sends_ctrl_v(true, true));
        assert!(!paste_sends_ctrl_v(false, false));
    }

    /// A program on the alternate screen gets ^V from ⌘V: the scratch shell
    /// binds it to write a marker, so only a forwarded Ctrl+V reaches it.
    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn cmd_v_reaches_a_full_screen_program_as_ctrl_v(cx: &mut TestAppContext) {
        use crate::features::workspace::isolated_with_shell;
        if isolated_with_shell(
            "features::terminal::pane_tests::cmd_v_reaches_a_full_screen_program_as_ctrl_v",
            true,
        ) {
            return;
        }
        cx.executor().allow_parking();
        let dir = folder();
        let (host, cx) = host(cx, dir.clone());
        std::fs::write(
            std::env::temp_dir().join("cmd-v.sh"),
            r#"handed() { printf ok > "$TMPDIR/cmd-v-handed"; }
bind '"\C-v": "handed\n"'
"#,
        )
        .unwrap();
        let at = bounds(cx, "terminal-input").center();
        cx.simulate_click(at, Modifiers::none());
        cx.run_until_parked();
        // A full-screen program: the alternate screen tells the pane so.
        cx.simulate_input(
            r#"source $TMPDIR/cmd-v.sh && printf '\033[?1049h' && printf ready > "$TMPDIR/cmd-v-ready""#,
        );
        cx.simulate_keystrokes("enter");
        wait_for("cmd-v-ready", "ready");
        // The pane reads the program's screen from the PTY, a loop turn later.
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            cx.run_until_parked();
            if host.read_with(cx, |host, cx| {
                host.terminal
                    .read(cx)
                    .modes()
                    .contains(super::Mode::ALT_SCREEN)
            }) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the program never took the alternate screen"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        // ⌘V is the pane's Paste action; with an image (and no text) on the
        // clipboard, a full-screen program without bracketed paste gets Ctrl+V.
        cx.update(|window, cx| {
            cx.write_to_clipboard(ClipboardItem {
                entries: vec![gpui_kit::ClipboardEntry::Image(
                    gpui_kit::Image::from_bytes(gpui_kit::ImageFormat::Png, vec![1, 2, 3]),
                )],
            });
            window.dispatch_action(Box::new(super::keys::Paste), cx);
        });
        wait_for("cmd-v-handed", "ok");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A full-screen program that asked for bracketed paste gets the paste
    /// itself from ⌘V, not a Ctrl+V: the scratch shell reads what arrives
    /// and writes it to a marker.
    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn cmd_v_pastes_into_a_full_screen_program_that_asked_for_paste(cx: &mut TestAppContext) {
        use crate::features::workspace::isolated_with_shell;
        if isolated_with_shell(
            "features::terminal::pane_tests::cmd_v_pastes_into_a_full_screen_program_that_asked_for_paste",
            true,
        ) {
            return;
        }
        cx.executor().allow_parking();
        let dir = folder();
        let (host, cx) = host(cx, dir.clone());
        std::fs::write(
            std::env::temp_dir().join("cmd-v-paste.sh"),
            "printf '\\033[?1049h\\033[?2004h'\nprintf ready > \"$TMPDIR/cmd-v-paste-ready\"\nIFS= read -r line\nprintf '%s' \"$line\" > \"$TMPDIR/cmd-v-pasted\"\n",
        )
        .unwrap();
        let at = bounds(cx, "terminal-input").center();
        cx.simulate_click(at, Modifiers::none());
        cx.run_until_parked();
        cx.simulate_input("source $TMPDIR/cmd-v-paste.sh");
        cx.simulate_keystrokes("enter");
        wait_for("cmd-v-paste-ready", "ready");
        // The pane reads the program's screen from the PTY, a loop turn later.
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            cx.run_until_parked();
            if host.read_with(cx, |host, cx| {
                host.terminal
                    .read(cx)
                    .modes()
                    .contains(super::Mode::ALT_SCREEN)
            }) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the program never took the alternate screen"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        cx.update(|window, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string("pasted words\n".to_string()));
            window.dispatch_action(Box::new(super::keys::Paste), cx);
        });
        // Between the brackets of a bracketed paste, as the program asked.
        wait_for(
            "cmd-v-pasted",
            &format!("{}[200~pasted words", char::from(27)),
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Plain text on the clipboard still pastes as text in a full-screen
    /// program without bracketed paste (e.g. nano, less, htop) instead of
    /// sending Ctrl+V.
    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn cmd_v_pastes_text_into_a_full_screen_program_without_bracketed_paste(
        cx: &mut TestAppContext,
    ) {
        use crate::features::workspace::isolated_with_shell;
        if isolated_with_shell(
            "features::terminal::pane_tests::cmd_v_pastes_text_into_a_full_screen_program_without_bracketed_paste",
            true,
        ) {
            return;
        }
        cx.executor().allow_parking();
        let dir = folder();
        let (host, cx) = host(cx, dir.clone());
        std::fs::write(
            std::env::temp_dir().join("cmd-v-text.sh"),
            "printf '\\033[?1049h'\nprintf ready > \"$TMPDIR/cmd-v-text-ready\"\nIFS= read -r line\nprintf '%s' \"$line\" > \"$TMPDIR/cmd-v-text-pasted\"\n",
        )
        .unwrap();
        let at = bounds(cx, "terminal-input").center();
        cx.simulate_click(at, Modifiers::none());
        cx.run_until_parked();
        cx.simulate_input("source $TMPDIR/cmd-v-text.sh");
        cx.simulate_keystrokes("enter");
        wait_for("cmd-v-text-ready", "ready");
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            cx.run_until_parked();
            if host.read_with(cx, |host, cx| {
                host.terminal
                    .read(cx)
                    .modes()
                    .contains(super::Mode::ALT_SCREEN)
            }) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the program never took the alternate screen"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        cx.update(|window, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string("plain words\n".to_string()));
            window.dispatch_action(Box::new(super::keys::Paste), cx);
        });
        wait_for("cmd-v-text-pasted", "plain words");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
