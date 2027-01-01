//! The built-in player: the reference external player
//! (`docs/examples/external-player`, the one source of it), carried in the
//! app, written to its data folder and run with the app's Node on a port of
//! its own. ♪ drives it as any external player ([`super::remote`]). One for
//! the whole app: it starts when ♪ first opens, ends when the app does (its
//! input closes, however the app ends) or when another source is chosen, and
//! before starting ♪ offers to install what it can't run without.

use std::io::{BufRead as _, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::Duration;

use gentle_core::external_player::{Needed, builtin_args, crash_line, listening_url, needed};
use gentle_core::player_tools::PlayerTool;
use gpui_kit::assets::IconName;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::Music;
use crate::features::setup::player_tools;
use crate::features::setup::{Fix, Status, Words};
use crate::shared::button::ActionButton;
use crate::shared::{language, ui};

/// The player's files, as the repository has them.
const FILES: [(&str, &str); 2] = [
    (
        "player.mjs",
        include_str!("../../../../../docs/examples/external-player/player.mjs"),
    ),
    (
        "websocket.mjs",
        include_str!("../../../../../docs/examples/external-player/websocket.mjs"),
    ),
];

/// Write the player into `dir`, replacing what another version of the app
/// left there; the script to run.
fn unpack(dir: &Path) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    for (name, text) in FILES {
        let path = dir.join(name);
        if std::fs::read(&path).ok().as_deref() != Some(text.as_bytes()) {
            std::fs::write(&path, text)?;
        }
    }
    Ok(dir.join(FILES[0].0))
}

/// A program still to be installed, and how.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Missing {
    pub tool: Needed,
    pub fix: Fix,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) enum State {
    #[default]
    Idle,
    Starting,
    /// With why the last install didn't get there.
    Missing {
        missing: Vec<Missing>,
        error: Option<String>,
    },
    /// The installer's last lines.
    Installing(Vec<String>),
    /// Listening at this address.
    Up(String),
    /// It didn't start, or stopped on its own.
    Failed(String),
}

#[derive(Default)]
pub(super) struct BuiltIn {
    state: State,
    /// Numbers the runs, so an abandoned one says nothing about a newer one.
    run: u64,
    /// A look, an install or a start is under way.
    busy: bool,
    /// The player lives while this is open.
    input: Option<ChildStdin>,
    /// Ends a player that hasn't said where it listens yet.
    starting: Option<mpsc::Sender<Heard>>,
}

impl Global for BuiltIn {}

pub(super) fn state(cx: &App) -> State {
    cx.try_global::<BuiltIn>()
        .map(|player| player.state.clone())
        .unwrap_or_default()
}

/// Where it listens, while it runs.
pub(super) fn url(cx: &App) -> Option<String> {
    match state(cx) {
        State::Up(url) => Some(url),
        _ => None,
    }
}

fn show(state: State, cx: &mut App) {
    if cx.default_global::<BuiltIn>().state != state {
        cx.global_mut::<BuiltIn>().state = state;
    }
}

/// ♪ opened: start it, unless it runs or something is already on its way.
pub(super) fn open(cx: &mut App) {
    let player = cx.default_global::<BuiltIn>();
    if player.busy || matches!(player.state, State::Up(_)) {
        return;
    }
    player.busy = true;
    player.run += 1;
    let run = player.run;
    // A list of what is missing stays while it is looked at again.
    if !matches!(player.state, State::Missing { .. }) {
        show(State::Starting, cx);
    }
    let words = Words::read(cx);
    cx.spawn(async move |cx| start(run, None, words, cx).await)
        .detach();
}

/// The Install button: everything that installs unattended, then start.
pub(super) fn install(cx: &mut App) {
    let player = cx.default_global::<BuiltIn>();
    let State::Missing { missing, .. } = player.state.clone() else {
        return;
    };
    if player.busy {
        return;
    }
    player.busy = true;
    player.run += 1;
    let run = player.run;
    show(State::Installing(Vec::new()), cx);
    let words = Words::read(cx);
    let (tx, rx) = async_channel::unbounded::<String>();
    cx.spawn(async move |cx| {
        let done = cx.background_executor().spawn(async move {
            let log = move |line: String| {
                let _ = tx.send_blocking(line);
            };
            let result = missing
                .iter()
                .filter(|missing| missing.fix == Fix::Auto)
                .try_for_each(|missing| match missing.tool {
                    Needed::Node => player_tools::install_node(&log, &words),
                    Needed::Mpv => player_tools::install(PlayerTool::Mpv, &log, &words),
                    Needed::YtDlp => player_tools::install(PlayerTool::YtDlp, &log, &words),
                });
            (result, words)
        });
        while let Ok(line) = rx.recv().await {
            cx.update(|cx| {
                if let State::Installing(mut lines) = state(cx)
                    && cx.global::<BuiltIn>().run == run
                {
                    lines.push(line);
                    lines.drain(..lines.len().saturating_sub(2));
                    show(State::Installing(lines), cx);
                }
            });
        }
        let (result, words) = done.await;
        start(run, result.err(), words, cx).await;
    })
    .detach();
}

/// Another source was chosen: end it.
pub(super) fn stop(cx: &mut App) {
    if cx
        .try_global::<BuiltIn>()
        .is_none_or(|player| !player.busy && player.state == State::Idle)
    {
        return;
    }
    let player = cx.global_mut::<BuiltIn>();
    player.run += 1;
    player.busy = false;
    player.input = None;
    if let Some(starting) = player.starting.take() {
        // Gone already: it just came up, and dropping its input ends it.
        let _ = starting.send(Heard::Stop);
    }
    player.state = State::Idle;
}

/// What it runs with.
struct Launch {
    node: PathBuf,
    mpv: PathBuf,
    ytdlp: PathBuf,
}

/// Blocking: the programs to run it with, or what is missing.
fn look(words: &Words) -> Result<Launch, Vec<Missing>> {
    let node = player_tools::node();
    let mut mpv = None;
    let mut ytdlp = None;
    let mut fixes = Vec::new();
    for tool in player_tools::status(words) {
        let path = tool.path.filter(|_| matches!(tool.status, Status::Ok(_)));
        match tool.tool {
            PlayerTool::Mpv => {
                fixes.push((Needed::Mpv, tool.fix));
                mpv = path;
            }
            PlayerTool::YtDlp => {
                fixes.push((Needed::YtDlp, tool.fix));
                ytdlp = path;
            }
        }
    }
    let missing = needed(node.is_some(), mpv.is_some(), ytdlp.is_some());
    match (node, mpv, ytdlp) {
        (Some(node), Some(mpv), Some(ytdlp)) => Ok(Launch {
            node,
            mpv: player_tools::not_the_wrapper(mpv),
            ytdlp,
        }),
        _ => Err(missing
            .into_iter()
            .map(|tool| Missing {
                tool,
                fix: fixes
                    .iter()
                    .find(|(named, _)| *named == tool)
                    .map_or(Fix::Auto, |(_, fix)| fix.clone()),
            })
            .collect()),
    }
}

/// A running player.
#[derive(Debug)]
struct Running {
    url: String,
    input: ChildStdin,
    child: Child,
    errors: Errors,
}

/// What a player wrote to its error output.
#[derive(Debug)]
struct Errors {
    /// The last lines.
    lines: Arc<Mutex<Vec<String>>>,
    /// Closed once it has all been read.
    read: mpsc::Receiver<()>,
}

/// The error lines kept: a crash's header is above its stack.
const ERROR_LINES: usize = 50;

impl Errors {
    fn read(output: Option<std::process::ChildStderr>) -> Self {
        let lines = Arc::new(Mutex::new(Vec::new()));
        let kept = lines.clone();
        let (done, read) = mpsc::channel::<()>();
        // Read to the end, so a full pipe never holds the player up.
        std::thread::spawn(move || {
            let _done = done;
            for line in output
                .map(BufReader::new)
                .into_iter()
                .flat_map(|e| e.lines())
                .map_while(Result::ok)
            {
                eprintln!("gentle-shell-gpui: built-in player: {line}");
                let mut kept = kept.lock().unwrap_or_else(PoisonError::into_inner);
                kept.push(line);
                let over = kept.len().saturating_sub(ERROR_LINES);
                kept.drain(..over);
            }
        });
        Self { lines, read }
    }

    /// Why it ended, if it said. Waits a moment for its last words, not for
    /// whoever else may hold its output.
    fn why(&self) -> Option<String> {
        let _ = self.read.recv_timeout(Duration::from_secs(1));
        let lines = self.lines.lock().unwrap_or_else(PoisonError::into_inner);
        crash_line(&lines.join("\n")).map(str::to_string)
    }
}

/// How long the player has to say where it listens.
const START_TIMEOUT: Duration = Duration::from_secs(30);

/// What a start waits for.
enum Heard {
    Line(String),
    /// Another source was chosen.
    Stop,
}

/// Where a start hears from, and how it is told to stop.
type Wait = (mpsc::Sender<Heard>, mpsc::Receiver<Heard>);

/// Why the player isn't up.
#[derive(Debug)]
enum NotUp {
    Stopped,
    /// It said nothing in time; its error, if it gave one.
    Late(Option<String>),
    /// It couldn't run or ended: why.
    Ended(String),
}

/// Blocking: run it and wait for the address it listens at.
fn launch(launch: &Launch, wait: Wait) -> Result<Running, NotUp> {
    let dir = crate::shared::data_dir::app()
        .ok_or_else(|| NotUp::Ended("no data folder".to_string()))?
        .join("player");
    let script = unpack(&dir).map_err(|e| NotUp::Ended(format!("{}: {e}", dir.display())))?;
    let child = pi_rpc::command(&launch.node)
        .args(builtin_args(&script.to_string_lossy()))
        .env("PATH", pi_rpc::child_path())
        .env("MPV", &launch.mpv)
        .env("YTDLP", &launch.ytdlp)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| NotUp::Ended(format!("{}: {e}", launch.node.display())))?;
    listen(child, wait, START_TIMEOUT)
}

/// Blocking: the address `child` prints, or why it isn't up; it is killed
/// then.
fn listen(mut child: Child, wait: Wait, timeout: Duration) -> Result<Running, NotUp> {
    let errors = Errors::read(child.stderr.take());
    let (tell, heard) = wait;
    let output = child.stdout.take();
    // It prints nothing else.
    std::thread::spawn(move || {
        let mut line = String::new();
        if let Some(output) = output {
            let _ = BufReader::new(output).read_line(&mut line);
        }
        let _ = tell.send(Heard::Line(line));
    });
    let heard = heard.recv_timeout(timeout);
    if let Ok(Heard::Line(line)) = &heard
        && let Some(url) = listening_url(line)
        && let Some(input) = child.stdin.take()
    {
        return Ok(Running {
            url,
            input,
            child,
            errors,
        });
    }
    let _ = child.kill();
    let status = child.wait();
    Err(match heard {
        Ok(Heard::Stop) => NotUp::Stopped,
        Ok(Heard::Line(_)) => NotUp::Ended(errors.why().unwrap_or_else(|| exit_words(status))),
        Err(_) => NotUp::Late(errors.why()),
    })
}

fn exit_words(status: std::io::Result<std::process::ExitStatus>) -> String {
    match status {
        Ok(status) => status.to_string(),
        Err(e) => e.to_string(),
    }
}

/// Look for what it needs and run it, as run `run`.
async fn start(run: u64, install_error: Option<String>, words: Words, cx: &mut AsyncApp) {
    let look = move || look(&words);
    let launch = |ready: Launch, wait| launch(&ready, wait);
    start_with(run, install_error, look, launch, cx).await
}

/// [`start`] with how it looks and launches.
async fn start_with<L: Send + 'static>(
    run: u64,
    install_error: Option<String>,
    look: impl FnOnce() -> Result<L, Vec<Missing>> + Send + 'static,
    launch: impl FnOnce(L, Wait) -> Result<Running, NotUp> + Send + 'static,
    cx: &mut AsyncApp,
) {
    let looked = cx.background_executor().spawn(async move { look() }).await;
    // Without `default_global`: looking must not notify the observers.
    let current = |cx: &mut App| {
        cx.try_global::<BuiltIn>()
            .is_some_and(|player| player.run == run)
    };
    let ready = match looked {
        Ok(ready) => ready,
        Err(missing) => {
            cx.update(|cx| {
                if current(cx) {
                    cx.global_mut::<BuiltIn>().busy = false;
                    let error = install_error;
                    show(State::Missing { missing, error }, cx);
                }
            });
            return;
        }
    };
    let (tell, heard) = mpsc::channel();
    let stopper = tell.clone();
    // Another source was chosen during the look: nothing runs.
    let wanted = cx.update(|cx| {
        let wanted = current(cx);
        if wanted {
            cx.global_mut::<BuiltIn>().starting = Some(stopper);
            show(State::Starting, cx);
        }
        wanted
    });
    if !wanted {
        return;
    }
    let launched = cx
        .background_executor()
        .spawn(async move { launch(ready, (tell, heard)) })
        .await;
    let (ended, exit) = async_channel::bounded(1);
    let started = cx.update(|cx| {
        // Another source meanwhile: dropping its input ends the player.
        if !current(cx) {
            if let Ok(Running {
                input, mut child, ..
            }) = launched
            {
                drop(input);
                std::thread::spawn(move || child.wait());
            }
            return false;
        }
        let player = cx.global_mut::<BuiltIn>();
        player.busy = false;
        player.starting = None;
        match launched {
            Ok(Running {
                url,
                input,
                mut child,
                errors,
            }) => {
                cx.global_mut::<BuiltIn>().input = Some(input);
                show(State::Up(url), cx);
                // A thread of its own: it waits for as long as the app runs.
                std::thread::spawn(move || {
                    let status = child.wait();
                    let why = errors.why().unwrap_or_else(|| exit_words(status));
                    let _ = ended.send_blocking(why);
                });
                true
            }
            Err(why) => {
                let why = match why {
                    NotUp::Ended(why) | NotUp::Late(Some(why)) => why,
                    NotUp::Late(None) => language::text(cx, "music.builtin.no_answer"),
                    // Only an abandoned run is told to stop.
                    NotUp::Stopped => return false,
                };
                show(State::Failed(why), cx);
                false
            }
        }
    });
    if started && let Ok(why) = exit.recv().await {
        cx.update(|cx| {
            if current(cx) {
                cx.global_mut::<BuiltIn>().input = None;
                show(State::Failed(why), cx);
            }
        });
    }
}

/// The catalog key that names a missing program and what it is for.
fn name_key(tool: Needed) -> &'static str {
    match tool {
        Needed::Node => "music.builtin.need.node",
        Needed::Mpv => "music.builtin.need.mpv",
        Needed::YtDlp => "music.builtin.need.ytdlp",
    }
}

impl Music {
    /// What ♪ shows instead of controls while the built-in player can't run:
    /// what to install, the install, or why it stopped.
    pub(super) fn render_builtin(&self, state: &State, cx: &mut Context<Self>) -> Option<Div> {
        let text = |cx: &App, key| language::text(cx, key);
        let line = |color: Hsla| div().w_full().text_xs().text_color(color);
        let button = |id: &'static str, icon: IconName, label: String| {
            ActionButton::new(id)
                .small()
                .icon(Icon::new(icon))
                .label(label)
        };
        let body = v_flex().w_full().gap_2();
        match state {
            State::Idle | State::Starting | State::Up(_) => None,
            State::Installing(lines) => Some(
                body.child(
                    h_flex()
                        .gap_2()
                        .text_xs()
                        .text_color(ui::fg())
                        .child(Spinner::new().xsmall().color(ui::accent_icon()))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(text(cx, "music.builtin.installing")),
                        ),
                )
                .children(lines.iter().map(|l| line(ui::muted()).child(l.clone()))),
            ),
            State::Failed(why) => Some(
                body.child(line(ui::danger()).child(text(cx, "music.builtin.failed")))
                    .child(line(ui::muted()).child(why.clone()))
                    .child(
                        h_flex().child(
                            button(
                                "music-builtin-retry",
                                IconName::RefreshCw,
                                text(cx, "music.builtin.retry"),
                            )
                            .primary()
                            .on_click(|_, _, cx| open(cx)),
                        ),
                    ),
            ),
            State::Missing { missing, error } => {
                let auto = missing.iter().any(|m| m.fix == Fix::Auto);
                let manual = missing.iter().any(|m| m.fix != Fix::Auto);
                let intro = if manual {
                    "music.builtin.needs_manual"
                } else {
                    "music.builtin.needs"
                };
                let mut body = body.child(line(ui::fg()).child(text(cx, intro)));
                for (index, missing) in missing.iter().enumerate() {
                    body = body.child(line(ui::muted()).child(text(cx, name_key(missing.tool))));
                    match &missing.fix {
                        Fix::Terminal(command) => {
                            let copied = command.clone();
                            body = body
                                .child(ui::well_box().px_3().py_2().child(command.clone()))
                                .child(
                                    h_flex().child(
                                        ActionButton::new(("music-builtin-copy", index))
                                            .small()
                                            .secondary()
                                            .icon(Icon::new(IconName::Copy))
                                            .label(text(cx, "onboarding.action.copy_command"))
                                            .on_click(move |_, _, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    copied.clone(),
                                                ))
                                            }),
                                    ),
                                );
                        }
                        Fix::Page(url) => {
                            let url = *url;
                            body = body.child(
                                h_flex().child(
                                    ActionButton::new(("music-builtin-page", index))
                                        .small()
                                        .secondary()
                                        .icon(Icon::new(IconName::ArrowUpRight))
                                        .label(text(cx, "onboarding.action.open_page"))
                                        .on_click(move |_, _, cx| cx.open_url(url)),
                                ),
                            );
                        }
                        _ => {}
                    }
                }
                Some(
                    body.when_some(error.clone(), |d, error| {
                        d.child(line(ui::danger()).child(text(cx, "music.builtin.install_failed")))
                            .child(line(ui::muted()).child(error))
                    })
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap_2()
                            .when(auto, |d| {
                                d.child(
                                    div()
                                        .debug_selector(|| "music-builtin-install".into())
                                        .child(
                                            button(
                                                "music-builtin-install",
                                                IconName::ArrowDown,
                                                text(cx, "music.builtin.install"),
                                            )
                                            .primary()
                                            .on_click(|_, _, cx| install(cx)),
                                        ),
                                )
                            })
                            .when(manual, |d| {
                                d.child(
                                    button(
                                        "music-builtin-check",
                                        IconName::RefreshCw,
                                        text(cx, "music.builtin.check_again"),
                                    )
                                    .secondary()
                                    .on_click(|_, _, cx| open(cx)),
                                )
                            }),
                    ),
                )
            }
        }
    }
}

/// Put the player in `state`, for tests of what ♪ shows.
#[cfg(test)]
pub(super) fn set_state(state: State, cx: &mut App) {
    show(state, cx);
}

#[cfg(test)]
mod tests {
    use gpui_kit::TestAppContext;

    use std::process::{Child, Stdio};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use super::{
        BuiltIn, FILES, Heard, NotUp, State, listen, open, start_with, state, stop, unpack,
    };

    /// A program that runs a script in the system's shell, run as the player
    /// is.
    fn program(windows: &str, unix: &str) -> Child {
        let (shell, args) = if cfg!(windows) {
            ("powershell", vec!["-NoProfile", "-Command", windows])
        } else {
            ("/bin/sh", vec!["-c", unix])
        };
        pi_rpc::command(shell)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    }

    fn silent() -> Child {
        program("Start-Sleep 8", "exec sleep 8")
    }

    #[test]
    fn a_silent_player_is_given_up_on() {
        let started = Instant::now();
        let result = listen(silent(), mpsc::channel(), Duration::from_millis(300));
        assert!(matches!(result, Err(NotUp::Late(None))));
        assert!(started.elapsed() < Duration::from_secs(6));
    }

    #[test]
    fn a_player_still_starting_is_ended_when_told_to_stop() {
        let started = Instant::now();
        let (tell, heard) = mpsc::channel();
        tell.send(Heard::Stop).unwrap();
        let result = listen(silent(), (tell, heard), Duration::from_secs(20));
        assert!(matches!(result, Err(NotUp::Stopped)));
        assert!(started.elapsed() < Duration::from_secs(6));
    }

    #[test]
    fn a_player_that_ends_says_why() {
        let child = program(
            "[Console]::Error.WriteLine('Error: boom'); \
             [Console]::Error.WriteLine('Node.js v22.1.0'); exit 1",
            "echo 'Error: boom' >&2; echo 'Node.js v22.1.0' >&2; exit 1",
        );
        let result = listen(child, mpsc::channel(), Duration::from_secs(60));
        assert!(
            matches!(&result, Err(NotUp::Ended(why)) if why == "Error: boom"),
            "{:?}",
            result.err()
        );
    }

    /// A start whose source was left during the tool check launches nothing.
    #[gpui::test]
    fn an_abandoned_start_launches_nothing(cx: &mut TestAppContext) {
        let launched = Arc::new(AtomicBool::new(false));
        let flag = launched.clone();
        cx.update(|cx| {
            let player = cx.default_global::<BuiltIn>();
            (player.run, player.busy) = (1, true);
            cx.spawn(async move |cx| {
                let launch = move |(), _| {
                    flag.store(true, Ordering::SeqCst);
                    Err(NotUp::Stopped)
                };
                start_with(1, None, || Ok(()), launch, cx).await
            })
            .detach();
            stop(cx);
        });
        cx.run_until_parked();
        assert!(!launched.load(Ordering::SeqCst));
    }

    /// Every window's ♪ asks; one start runs.
    #[gpui::test]
    fn opening_twice_starts_once(cx: &mut TestAppContext) {
        cx.update(|cx| {
            open(cx);
            open(cx);
            assert_eq!(cx.global::<BuiltIn>().run, 1);
            assert_eq!(state(cx), State::Starting);
            stop(cx);
            assert_eq!(state(cx), State::Idle);
        });
    }

    #[test]
    fn the_carried_player_replaces_another_versions_files() {
        let dir = std::env::temp_dir().join(format!("gs-builtin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let script = unpack(&dir).unwrap();
        let read = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap();
        let fresh = FILES.map(|(name, text)| read(name) == text);
        std::fs::write(&script, "an older player").unwrap();
        std::fs::remove_file(dir.join("websocket.mjs")).unwrap();
        unpack(&dir).unwrap();
        let again = FILES.map(|(name, text)| read(name) == text);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(script, dir.join("player.mjs"));
        assert_eq!((fresh, again), ([true; 2], [true; 2]));
    }
}
