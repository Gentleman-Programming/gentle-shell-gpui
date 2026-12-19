//! Music: gentle-stream (the generative player behind Gentle Shell's
//! `/gentle:music`) in the title bar. A ♪ button appears once the player is
//! installed (Configuration → Music); it opens a small player with the piece
//! you hear, play/pause, next, volume and a mood field ("rainy night in a
//! small café") that recomposes the music at the next bar.
//!
//! Every control is one `gentle-stream ctl <action> --json` process
//! ([`client`]): `start` attaches to or starts the player, `status` polls it,
//! `volume` and `mood` steer it, `toggle`/`next`/`stop` control it. Starting
//! and reading a mood are gentle-stream's own job (its `start` may open
//! audio, its `mood` may invoke Gentle Shell's model), so the app never
//! re-implements startup or the model prompt.
//!
//! Cheap when idle: the state is polled every few seconds (to follow a player
//! started elsewhere); the popover polls a little faster while it is open.

mod client;
mod view;

pub use view::title_button;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gentle_core::music::MusicState;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::slider::{SliderEvent, SliderState};
use gpui_kit::*;

use crate::features::setup::music::{self as setup, MusicStatus};
use crate::shared::language;

/// How often a window in the background checks whether it came back.
const INACTIVE_POLL: Duration = Duration::from_secs(2);
/// A status or control request answers in well under this.
const CONTROL_TIMEOUT: Duration = Duration::from_secs(8);
/// Starting the player, or the model reading a mood, may take a while.
const SLOW_TIMEOUT: Duration = Duration::from_secs(120);
/// After the user moves the volume, the player's reported value is ignored
/// this long so an older poll can't snap the slider back.
const VOLUME_SETTLE: Duration = Duration::from_millis(1500);

/// One ctl request to run off the main thread.
struct Request {
    action: &'static str,
    value: Option<String>,
    timeout: Duration,
}

impl Request {
    fn slow(action: &'static str) -> Self {
        Self {
            action,
            value: None,
            timeout: SLOW_TIMEOUT,
        }
    }
}

/// Where the Gentle Shell that reads a mood comes from.
enum MoodShell {
    /// A backend's own `gentle-shell`, on its login PATH.
    InBackend,
    /// This computer's, found off the UI thread ([`local_mood_shell`]);
    /// `missing` is the note when there is none, `unwritable` the start of
    /// the one when its launcher can't be written.
    Here { missing: String, unwritable: String },
}

/// This computer's Gentle Shell for gentle-stream's `--gentle-shell`: the
/// embedded one as a launcher it can run ([`stream_launcher`], in
/// `<app data dir>/launchers`), never asking Engram its version
/// ([`pi_rpc::embedded_launcher`]); else the launcher
/// [`pi_rpc::resolve_backend`] finds. Blocking (the login PATH may be read):
/// off the UI thread.
fn local_mood_shell(missing: String, unwritable: String) -> Result<PathBuf, String> {
    mood_shell(
        pi_rpc::embedded_launcher(),
        embedded_mood_shell,
        || {
            pi_rpc::resolve_backend(&std::env::temp_dir())
                .ok()
                .map(|spec| spec.launcher)
        },
        missing,
        unwritable,
    )
}

/// [`local_mood_shell`] given the `embedded` Shell, how its launcher is
/// written (`write`) and how another is found (`found`): a launcher that
/// can't be written is `unwritable` followed by why; none found is
/// `missing`.
fn mood_shell(
    embedded: Option<pi_rpc::EmbeddedLauncher>,
    write: impl FnOnce(&pi_rpc::EmbeddedLauncher) -> std::io::Result<PathBuf>,
    found: impl FnOnce() -> Option<PathBuf>,
    missing: String,
    unwritable: String,
) -> Result<PathBuf, String> {
    match embedded {
        Some(embedded) => write(&embedded).map_err(|e| format!("{unwritable} {e}")),
        None => found().ok_or(missing),
    }
}

#[cfg(unix)]
fn embedded_mood_shell(embedded: &pi_rpc::EmbeddedLauncher) -> std::io::Result<PathBuf> {
    let dir = crate::shared::data_dir::app()
        .ok_or_else(|| std::io::Error::other("no data folder"))?
        .join("launchers");
    stream_launcher(embedded, &dir)
}

/// gentle-stream (POSIX only) never plays here off Unix.
#[cfg(not(unix))]
fn embedded_mood_shell(embedded: &pi_rpc::EmbeddedLauncher) -> std::io::Result<PathBuf> {
    Ok(embedded.cli.clone())
}

/// Tells apart the temporary files of [`stream_launcher`]'s writes
/// overlapping in one process.
#[cfg(unix)]
static LAUNCHER_TEMPS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// How many taken temporary names [`stream_launcher`] steps over before
/// giving up.
#[cfg(unix)]
const LAUNCHER_TEMP_ATTEMPTS: u32 = 16;

/// `<dir>/gentle-shell`, a script running the embedded Gentle Shell
/// (`launcher`): gentle-stream runs `--gentle-shell` as one program
/// (`<it> -- -p …`) with its own environment, while the embedded one is a
/// Node and a script with homes of its own (S3), so the script sets its
/// environment and runs both. It holds that whole environment, so only its
/// owner may read or run it (0700). Written (atomically, through a
/// temporary file of its own per call, removed when it can't be put in
/// place; a temporary name already taken, by a crashed run whose process
/// id this one reuses, is stepped over up to 16 times) only when its text
/// or mode changes; a variable whose name the shell can't export is left
/// out. One the system won't run (a data folder on a `noexec` mount) is an
/// error naming it, here rather than at the mood request.
#[cfg(unix)]
fn stream_launcher(launcher: &pi_rpc::EmbeddedLauncher, dir: &Path) -> std::io::Result<PathBuf> {
    let path = stream_launcher_counting(launcher, dir, &LAUNCHER_TEMPS)?;
    runnable(&path)?;
    Ok(path)
}

/// Whether `path` may run (`access(X_OK)`, which also refuses a file on a
/// `noexec` mount); the error names it.
#[cfg(unix)]
fn runnable(path: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt as _;
    unsafe extern "C" {
        fn access(path: *const std::ffi::c_char, mode: i32) -> i32;
    }
    const X_OK: i32 = 1;
    let c_path = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidInput, error))?;
    // SAFETY: `c_path` is a live, NUL-terminated C string.
    if unsafe { access(c_path.as_ptr(), X_OK) } == 0 {
        return Ok(());
    }
    let error = std::io::Error::last_os_error();
    Err(std::io::Error::new(
        error.kind(),
        format!("{}: {error}", path.display()),
    ))
}

/// [`stream_launcher`] numbering its temporary names from `temps`.
#[cfg(unix)]
fn stream_launcher_counting(
    launcher: &pi_rpc::EmbeddedLauncher,
    dir: &Path,
    temps: &std::sync::atomic::AtomicU64,
) -> std::io::Result<PathBuf> {
    use std::io::Write as _;
    use std::os::unix::ffi::OsStrExt as _;
    use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
    use std::sync::atomic::Ordering;

    const MODE: u32 = 0o700;

    fn quoted(out: &mut Vec<u8>, value: &std::ffi::OsStr) {
        out.push(b'\'');
        for &byte in value.as_bytes() {
            if byte == b'\'' {
                out.extend_from_slice(b"'\\''");
            } else {
                out.push(byte);
            }
        }
        out.push(b'\'');
    }
    let name = |key: &str| {
        key.bytes()
            .next()
            .is_some_and(|b| b == b'_' || b.is_ascii_alphabetic())
            && key.bytes().all(|b| b == b'_' || b.is_ascii_alphanumeric())
    };
    let mut script = b"#!/bin/sh\n# The Gentle Shell inside Gentle Shell GPUI, for gentle-stream. Written by the app.\n".to_vec();
    for (key, value) in launcher.env.iter().filter(|(key, _)| name(key)) {
        script.extend_from_slice(format!("export {key}=").as_bytes());
        quoted(&mut script, value);
        script.push(b'\n');
    }
    script.extend_from_slice(b"exec ");
    quoted(&mut script, launcher.node.as_os_str());
    script.push(b' ');
    quoted(&mut script, launcher.cli.as_os_str());
    script.extend_from_slice(b" \"$@\"\n");
    let path = dir.join("gentle-shell");
    let current = std::fs::metadata(&path)
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o777 == MODE)
        && std::fs::read(&path).is_ok_and(|current| current == script);
    if current {
        return Ok(path);
    }
    std::fs::create_dir_all(dir)?;
    // A name a crashed run left (its process id reused by this one) is
    // stepped over, a bounded number of times.
    let mut attempts = 0;
    let (temp, mut file) = loop {
        let temp = dir.join(format!(
            ".gentle-shell.{}.{}.tmp",
            std::process::id(),
            temps.fetch_add(1, Ordering::Relaxed)
        ));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(MODE)
            .open(&temp)
        {
            Ok(file) => break (temp, file),
            Err(error)
                if error.kind() == std::io::ErrorKind::AlreadyExists
                    && attempts < LAUNCHER_TEMP_ATTEMPTS =>
            {
                attempts += 1;
            }
            Err(error) => return Err(error),
        }
    };
    let placed = file
        .write_all(&script)
        // The umask may have narrowed it.
        .and_then(|()| file.set_permissions(std::fs::Permissions::from_mode(MODE)))
        .and_then(|()| {
            drop(file);
            std::fs::rename(&temp, &path)
        });
    if let Err(error) = placed {
        let _ = std::fs::remove_file(&temp);
        return Err(error);
    }
    Ok(path)
}

/// Run one ctl request against the player in `backend` (`None`: this
/// computer). `Ok(None)` means nothing is playing (or the player is gone),
/// which callers take as cleanly stopped.
fn run_request_in(
    backend: Option<&gentle_core::backend::Backend>,
    action: &str,
    value: Option<&str>,
    shell: Option<&Path>,
    timeout: Duration,
) -> Result<Option<MusicState>, String> {
    let Some(player) = setup::player_in(backend) else {
        return Ok(None);
    };
    match client::run(&player, backend, action, value, shell, timeout) {
        Ok(state) => Ok(state),
        Err(client::Error::NoPlayer) => Ok(None),
        Err(client::Error::Failed(error)) => Err(error),
    }
}

/// Which player this app started (its backend, `None` inside: this
/// computer), so quitting stops that one, whichever backend is chosen then.
#[derive(Debug, Default, PartialEq)]
struct Owned(Option<Option<gentle_core::backend::Backend>>);

impl Owned {
    /// The player in `at` is ours from now on.
    fn claim(&mut self, at: Option<gentle_core::backend::Backend>) {
        self.0 = Some(at);
    }

    /// A status from `at` found no player there: ours is gone when it was
    /// that one (and nothing is still starting it). A status from another
    /// backend says nothing about ours.
    fn none_in(&mut self, at: &Option<gentle_core::backend::Backend>, busy: bool) {
        if !busy && self.0.as_ref() == Some(at) {
            self.0 = None;
        }
    }

    /// The backend of the player to stop on quit.
    fn stop_in(&self) -> Option<Option<&gentle_core::backend::Backend>> {
        self.0.as_ref().map(Option::as_ref)
    }
}

/// What the player is busy with.
#[derive(Clone, Debug, PartialEq)]
pub enum Job {
    Starting,
    Composing(String),
}

/// The title-bar button's look changed (installed, playing, paused).
pub struct MusicChanged;

pub struct Music {
    status: Option<MusicStatus>,
    /// `None`: nothing is playing.
    state: Option<MusicState>,
    job: Option<Job>,
    /// The last mood's result or the last error: text and whether it went well.
    note: Option<(String, bool)>,
    /// The player is open: poll faster.
    watching: bool,
    mood: Entity<InputState>,
    volume: Entity<SliderState>,
    /// The user is dragging the volume: the player's value doesn't move it.
    sliding: bool,
    /// A `volume` request is running: drags only update `volume_pending`.
    volume_in_flight: bool,
    /// The latest volume the user chose that no request carries yet.
    volume_pending: Option<u32>,
    /// When the user last moved the volume: answers to polls started before
    /// it carry the old value, so the slider ignores the player for a moment.
    volume_touched: Option<Instant>,
    /// The player this app started, so quitting the app stops it.
    started_here: Owned,
    _poll: Task<()>,
    _job: Task<()>,
    _status: Task<()>,
    _subscriptions: [Subscription; 3],
}

impl EventEmitter<MusicChanged> for Music {}

impl Music {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mood = cx.new(|cx| {
            InputState::new(window, cx).placeholder(language::text(cx, "music.mood.placeholder"))
        });
        let volume = cx.new(|_| {
            SliderState::new()
                .min(0.)
                .max(100.)
                .step(1.)
                .default_value(80.)
        });
        let subscriptions = [
            cx.subscribe_in(&mood, window, |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.submit_mood(window, cx);
                }
            }),
            cx.subscribe(&volume, |this, _, event: &SliderEvent, cx| {
                let (value, done) = match event {
                    SliderEvent::Change(value) => (value.start(), false),
                    SliderEvent::Release(value) => (value.start(), true),
                };
                this.sliding = !done;
                let percent = value.round().clamp(0., 100.) as u32;
                this.set_volume(percent, cx);
            }),
            // A language chosen later: the mood field keeps the prompt it was
            // made with until it is given the new one (this view is made once
            // with the workspace).
            cx.observe_global_in::<language::InterfaceLanguage>(window, |this, window, cx| {
                this.refresh_placeholder(window, cx)
            }),
        ];
        let mut this = Self {
            status: None,
            state: None,
            job: None,
            note: None,
            watching: false,
            mood,
            volume,
            sliding: false,
            volume_in_flight: false,
            volume_pending: None,
            volume_touched: None,
            started_here: Owned::default(),
            _poll: Task::ready(()),
            _job: Task::ready(()),
            _status: Task::ready(()),
            _subscriptions: subscriptions,
        };
        this._poll = cx.spawn_in(window, async move |this, cx| {
            loop {
                // Nobody looks at a window in the background: check back
                // without asking the player.
                let Ok((wait, poll)) = this.update_in(cx, |this, window, _| {
                    if window.is_window_active() {
                        this.next_poll()
                    } else {
                        (INACTIVE_POLL, None)
                    }
                }) else {
                    return;
                };
                cx.background_executor().timer(wait).await;
                crate::shared::diagnostics::tick();
                let Some(action) = poll else { continue };
                let at = setup::player_backend();
                let asked = at.clone();
                let result = cx
                    .background_executor()
                    .spawn(async move {
                        run_request_in(asked.as_ref(), action, None, None, CONTROL_TIMEOUT)
                    })
                    .await;
                if this
                    .update_in(cx, |this, window, cx| this.apply(result, &at, window, cx))
                    .is_err()
                {
                    return;
                }
            }
        });
        this.refresh(cx);
        this
    }

    /// A language chosen later: the mood field keeps the prompt it was made
    /// with until it is given the new one.
    fn refresh_placeholder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let placeholder = language::text(cx, "music.mood.placeholder");
        self.mood.update(cx, |state, cx| {
            state.set_placeholder(placeholder, window, cx)
        });
        cx.notify();
    }

    /// Look for the player again (after Configuration installs or removes it).
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self._status = cx.spawn(async move |this, cx| {
            let status = cx
                .background_executor()
                .spawn(async { setup::status() })
                .await;
            let _ = this.update(cx, |this, cx| {
                if !status.usable() {
                    this.state = None;
                }
                this.status = Some(status);
                cx.emit(MusicChanged);
                cx.notify();
            });
        });
    }

    /// The button shows: gentle-stream is installed and runs here.
    pub fn available(&self) -> bool {
        self.status.as_ref().is_some_and(MusicStatus::usable)
    }

    pub fn playing(&self) -> bool {
        self.state.as_ref().is_some_and(|s| s.playing)
    }

    pub fn is_open(&self) -> bool {
        self.watching
    }

    /// The same controlled popover is opened by its trigger or a slash command.
    pub fn set_open(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.watching == open {
            return;
        }
        self.watching = open;
        crate::features::browser::popover_open("music", open, window, cx);
        cx.emit(MusicChanged);
        cx.notify();
    }

    /// Use the existing ctl client and mood workflow, never a chat prompt.
    pub fn run_command(&mut self, args: &str, cx: &mut Context<Self>) {
        match args.trim() {
            "" | "status" => self.send_status(cx),
            "next" => self.next(cx),
            "stop" => self.stop(cx),
            "play" => self.send("play", None, None, CONTROL_TIMEOUT, cx),
            "pause" => self.send("pause", None, None, CONTROL_TIMEOUT, cx),
            mood => self.set_mood(mood.to_string(), cx),
        }
    }

    fn next_poll(&self) -> (Duration, Option<&'static str>) {
        if !self.available() {
            return (Duration::from_secs(5), None);
        }
        let wait = if self.watching {
            Duration::from_secs(1)
        } else if self.state.is_some() {
            Duration::from_millis(1500)
        } else {
            // A player started elsewhere (`/gentle:music` in a terminal) shows up.
            Duration::from_secs(4)
        };
        (wait, Some("status"))
    }

    /// `result` of a request to the player in `at`.
    fn apply(
        &mut self,
        result: Result<Option<MusicState>, String>,
        at: &Option<gentle_core::backend::Backend>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let before = (self.state.is_some(), self.playing());
        let mut changed = false;
        match result {
            Ok(Some(state)) => {
                let volume = (state.volume * 100.).round();
                let slider = self.volume.read(cx).value().start();
                let settling = self.volume_in_flight
                    || self.volume_pending.is_some()
                    || self
                        .volume_touched
                        .is_some_and(|at| at.elapsed() < VOLUME_SETTLE);
                if !self.sliding && !settling && (slider - volume).abs() >= 1. {
                    self.volume
                        .update(cx, |s, cx| s.set_value(volume, window, cx));
                }
                changed |= self.state.as_ref() != Some(&state);
                self.state = Some(state);
            }
            Ok(None) => {
                changed = self.state.is_some();
                self.state = None;
                // The player this app started is gone (nothing is still
                // starting it): one that shows up later isn't ours to stop.
                let busy = self.job.is_some();
                self.started_here.none_in(at, busy);
            }
            Err(error) => {
                let note = Some((error, false));
                changed = self.note != note;
                self.note = note;
            }
        }
        if before != (self.state.is_some(), self.playing()) {
            cx.emit(MusicChanged);
        }
        // Polls mostly bring the same state: redraw only for news.
        if changed {
            cx.notify();
        }
    }

    /// A control (`toggle`, `next`, `stop`, `volume`), answered with the new
    /// state.
    fn send(
        &mut self,
        action: &'static str,
        value: Option<String>,
        shell: Option<PathBuf>,
        timeout: Duration,
        cx: &mut Context<Self>,
    ) {
        let at = setup::player_backend();
        let asked = at.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    run_request_in(
                        asked.as_ref(),
                        action,
                        value.as_deref(),
                        shell.as_deref(),
                        timeout,
                    )
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| this.apply(result, &at, window, cx));
        })
        .detach();
    }

    /// The user moved the volume. Each request is a whole process (about half
    /// a second), so a drag never queues one per step: one request runs at a
    /// time and, when it ends, the latest value (if it changed) goes next.
    fn set_volume(&mut self, percent: u32, cx: &mut Context<Self>) {
        self.volume_touched = Some(Instant::now());
        self.volume_pending = Some(percent);
        if !self.volume_in_flight {
            self.flush_volume(cx);
        }
    }

    fn flush_volume(&mut self, cx: &mut Context<Self>) {
        let Some(percent) = self.volume_pending.take() else {
            return;
        };
        self.volume_in_flight = true;
        let at = setup::player_backend();
        let asked = at.clone();
        cx.spawn(async move |this, cx| {
            let value = percent.to_string();
            let result = cx
                .background_executor()
                .spawn(async move {
                    run_request_in(
                        asked.as_ref(),
                        "volume",
                        Some(&value),
                        None,
                        CONTROL_TIMEOUT,
                    )
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.volume_in_flight = false;
                this.volume_touched = Some(Instant::now());
                if this.volume_pending.is_some() {
                    // A newer value is waiting: this answer is already stale.
                    this.flush_volume(cx);
                } else {
                    this.apply(result, &at, window, cx);
                }
            });
        })
        .detach();
    }

    fn send_status(&mut self, cx: &mut Context<Self>) {
        self.send("status", None, None, CONTROL_TIMEOUT, cx);
    }

    pub fn toggle(&mut self, cx: &mut Context<Self>) {
        self.send("toggle", None, None, CONTROL_TIMEOUT, cx);
    }

    pub fn next(&mut self, cx: &mut Context<Self>) {
        self.send("next", None, None, CONTROL_TIMEOUT, cx);
    }

    /// The app is quitting: stop the music it started, even before a poll
    /// saw it play. A player started elsewhere (`/gentle:music` in a
    /// terminal) keeps playing. Blocking, but one bounded request.
    pub fn shutdown(&self) {
        if let Some(at) = self.started_here.stop_in() {
            let _ = run_request_in(at, "stop", None, None, CONTROL_TIMEOUT);
        }
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        self.note = None;
        self.send("stop", None, None, CONTROL_TIMEOUT, cx);
    }

    /// Send what the mood field says, and clear it.
    fn submit_mood(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.mood.read(cx).value().trim().to_string();
        if text.is_empty() || self.job.is_some() {
            return;
        }
        self.mood.update(cx, |s, cx| s.set_value("", window, cx));
        self.set_mood(text, cx);
    }

    /// Start the player (the default lo-fi piece).
    pub fn start(&mut self, cx: &mut Context<Self>) {
        let backend = setup::player_backend();
        self.run_job(
            Job::Starting,
            vec![Request::slow("start")],
            false,
            None,
            backend,
            cx,
        );
    }

    /// Recompose to `mood` (starting the player when nothing plays).
    pub fn set_mood(&mut self, mood: String, cx: &mut Context<Self>) {
        // In a backend the player runs there, with its login PATH: its
        // `gentle-shell` reads the mood.
        // Here it is found with the job, off the UI thread.
        let backend = setup::player_backend();
        let shell = if backend.is_some() {
            MoodShell::InBackend
        } else {
            MoodShell::Here {
                missing: language::text(cx, "music.install_first"),
                unwritable: language::text(cx, "music.launcher_failed"),
            }
        };
        let mut requests = Vec::new();
        // A mood applied to nothing starts the player first: `ctl mood` only
        // attaches to a running one, while `ctl start` is the one that may
        // spawn.
        if self.state.is_none() {
            requests.push(Request::slow("start"));
        }
        requests.push(Request {
            action: "mood",
            value: Some(mood.clone()),
            timeout: SLOW_TIMEOUT,
        });
        self.run_job(
            Job::Composing(mood),
            requests,
            true,
            Some(shell),
            backend,
            cx,
        );
    }

    /// Runs `requests` in order off the UI thread, until one fails, against
    /// the player in `backend` (`None`: this computer) for the whole job,
    /// even if the user switches backends meanwhile. With `shell`, the
    /// Gentle Shell `mood` passes is found first; without one, nothing runs.
    /// Starting (or a mood with nothing playing) makes the player ours only
    /// once that Shell is ready, right before the first request: a quit
    /// while it is prepared leaves a player started elsewhere alone.
    fn run_job(
        &mut self,
        job: Job,
        requests: Vec<Request>,
        note_on_success: bool,
        shell: Option<MoodShell>,
        backend: Option<gentle_core::backend::Backend>,
        cx: &mut Context<Self>,
    ) {
        if self.job.is_some() {
            return;
        }
        let claim = self.state.is_none();
        let owner = backend.clone();
        self.job = Some(job);
        self.note = None;
        cx.notify();
        self._job = cx.spawn(async move |this, cx| {
            let prepared = cx
                .background_executor()
                .spawn(async move {
                    match shell {
                        None => Ok(None),
                        Some(MoodShell::InBackend) => Ok(Some(PathBuf::from("gentle-shell"))),
                        Some(MoodShell::Here {
                            missing,
                            unwritable,
                        }) => local_mood_shell(missing, unwritable).map(Some),
                    }
                })
                .await;
            // No Gentle Shell to read the mood: nothing starts.
            let result = match prepared {
                Err(note) => Err(note),
                Ok(shell) => {
                    if this
                        .update(cx, |this, _| {
                            if claim {
                                this.started_here.claim(owner);
                            }
                        })
                        .is_err()
                    {
                        return;
                    }
                    cx.background_executor()
                        .spawn(async move {
                            let mut last: Result<Option<MusicState>, String> = Ok(None);
                            for request in requests {
                                let shell = (request.action == "mood")
                                    .then_some(shell.as_deref())
                                    .flatten();
                                last = run_request_in(
                                    backend.as_ref(),
                                    request.action,
                                    request.value.as_deref(),
                                    shell,
                                    request.timeout,
                                );
                                if last.is_err() {
                                    break;
                                }
                            }
                            last
                        })
                        .await
                }
            };
            let _ = this.update(cx, |this, cx| {
                this.job = None;
                this.note = match &result {
                    Ok(Some(state)) if note_on_success => Some((
                        format!(
                            "{} {}",
                            language::text(cx, "music.now_playing.prefix"),
                            state.name
                        ),
                        true,
                    )),
                    Ok(_) => None,
                    Err(error) => Some((error.clone(), false)),
                };
                // Show the new piece now rather than at the next slow poll.
                this.send_status(cx);
                cx.notify();
            });
        });
    }
}

#[cfg(test)]
mod owned_tests {
    use super::Owned;
    use gentle_core::backend::Backend;

    /// CodeRabbit r2: the player started in one backend stays ours while
    /// another backend (chosen meanwhile) has none; quitting stops it there.
    #[test]
    fn the_player_started_stays_tied_to_its_backend() {
        let wsl = Some(Backend::Wsl {
            distro: "dev".into(),
        });
        let mut owned = Owned::default();
        assert_eq!(owned.stop_in(), None);
        owned.claim(None);
        owned.none_in(&wsl, false);
        assert_eq!(
            owned.stop_in(),
            Some(None),
            "another backend's empty status"
        );
        owned.none_in(&None, true);
        assert_eq!(owned.stop_in(), Some(None), "still being started");
        owned.none_in(&None, false);
        assert_eq!(owned.stop_in(), None, "its own backend has none: gone");
        owned.claim(wsl.clone());
        owned.none_in(&None, false);
        assert_eq!(owned.stop_in(), Some(wsl.as_ref()));
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::{LAUNCHER_TEMP_ATTEMPTS, mood_shell, stream_launcher, stream_launcher_counting};
    use std::ffi::OsString;
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn scratch(name: &str) -> Scratch {
        let dir = std::env::temp_dir().join(format!("music-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }

    fn executable(path: &Path, body: &str) {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// S23: gentle-stream runs `--gentle-shell` as one program with its own
    /// environment (`<it> -- -p …`); the embedded Gentle Shell gets a script
    /// that runs its Node with its `gentle-shell.mjs`, in its homes.
    #[test]
    fn gentle_stream_gets_a_launcher_it_can_run() {
        let dir = scratch("launcher");
        let node = dir.0.join("node");
        // Prints the script it was given, its arguments and the home it got.
        executable(
            &node,
            r#"printf '%s\n' "$@"; printf 'home=%s\n' "$GENTLE_SHELL_HOME""#,
        );
        let cli = dir.0.join("shell dir").join("gentle-shell.mjs");
        let home = dir.0.join("it's home").join("agent");
        let launcher = pi_rpc::EmbeddedLauncher {
            node: node.clone(),
            cli: cli.clone(),
            env: vec![
                ("GENTLE_SHELL_HOME".into(), home.clone().into_os_string()),
                ("NOT A NAME".into(), OsString::from("x")),
            ],
        };
        let launchers = dir.0.join("launchers");
        let shell = stream_launcher(&launcher, &launchers).unwrap();
        assert_eq!(shell, launchers.join("gentle-shell"));
        let mut command = std::process::Command::new(&shell);
        command.args(["--", "-p", "a mood"]);
        std::process::Command::env_remove(&mut command, "GENTLE_SHELL_HOME");
        let out = command.output().unwrap();
        assert!(out.status.success(), "{out:?}");
        assert_eq!(
            String::from_utf8(out.stdout).unwrap(),
            format!(
                "{}\n--\n-p\na mood\nhome={}\n",
                cli.display(),
                home.display()
            )
        );
        // Written again only when it changes.
        let written = std::fs::read(&shell).unwrap();
        assert_eq!(stream_launcher(&launcher, &launchers).unwrap(), shell);
        assert_eq!(std::fs::read(&shell).unwrap(), written);
        assert!(!String::from_utf8_lossy(&written).contains("NOT A NAME"));
    }

    fn launcher(dir: &Path, home: &str) -> pi_rpc::EmbeddedLauncher {
        pi_rpc::EmbeddedLauncher {
            node: dir.join("node"),
            cli: dir.join("gentle-shell.mjs"),
            env: vec![("GENTLE_SHELL_HOME".into(), OsString::from(home))],
        }
    }

    fn temps(dir: &Path) -> Vec<String> {
        std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".tmp"))
            .collect()
    }

    /// R1-001: it exports the embedded Shell's whole environment, so only
    /// its owner may read it; one an earlier version left readable by
    /// others is tightened even when its text is the same.
    #[test]
    fn the_launcher_is_private_to_its_owner() {
        let dir = scratch("private");
        let launchers = dir.0.join("launchers");
        let launcher = launcher(&dir.0, "/home");
        let shell = stream_launcher(&launcher, &launchers).unwrap();
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&shell), 0o700);
        std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(stream_launcher(&launcher, &launchers).unwrap(), shell);
        assert_eq!(mode(&shell), 0o700);
    }

    /// R3-003: an unchanged launcher is left alone (same file, same
    /// modification time); a different environment or Node rewrites it.
    #[test]
    fn the_launcher_is_rewritten_only_when_it_changes() {
        let dir = scratch("rewrite");
        let launchers = dir.0.join("launchers");
        let first = launcher(&dir.0, "/first");
        let shell = stream_launcher(&first, &launchers).unwrap();
        let stamp = |path: &Path| {
            let meta = std::fs::metadata(path).unwrap();
            (meta.ino(), meta.modified().unwrap())
        };
        let before = stamp(&shell);
        std::thread::sleep(std::time::Duration::from_millis(20));
        stream_launcher(&first, &launchers).unwrap();
        assert_eq!(stamp(&shell), before);

        let other_env = launcher(&dir.0, "/second");
        stream_launcher(&other_env, &launchers).unwrap();
        assert_ne!(stamp(&shell), before);
        let text = std::fs::read_to_string(&shell).unwrap();
        assert!(
            text.contains("export GENTLE_SHELL_HOME='/second'"),
            "{text}"
        );

        // Another Node (in a folder whose name needs quoting): the launcher
        // runs that one.
        executable(&other_env.node, "echo first");
        let mut other_node = other_env.clone();
        other_node.node = dir.0.join("it's other").join("node");
        std::fs::create_dir_all(other_node.node.parent().unwrap()).unwrap();
        executable(&other_node.node, "echo second");
        let runs = || {
            let out = std::process::Command::new(&shell).output().unwrap();
            assert!(out.status.success(), "{out:?}");
            String::from_utf8(out.stdout).unwrap()
        };
        assert_eq!(runs(), "first\n");
        stream_launcher(&other_node, &launchers).unwrap();
        assert_eq!(runs(), "second\n");
        assert!(temps(&launchers).is_empty());
    }

    /// A folder where nothing may run (a `noexec` mount) that this user
    /// can write to, found by running a script there; `None` when there is
    /// none.
    fn noexec_dir() -> Option<PathBuf> {
        let candidates = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .into_iter()
            .chain(["/dev/shm", "/run/lock"].map(PathBuf::from));
        candidates.into_iter().find(|dir| {
            use std::io::Write as _;
            use std::os::unix::fs::OpenOptionsExt as _;
            let probe = dir.join(format!("music-noexec-probe-{}", std::process::id()));
            // Made here, never through a link or a file someone left there
            // (a shared folder): a candidate where that fails is skipped.
            let written = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o700)
                .open(&probe)
                .and_then(|mut file| file.write_all(b"#!/bin/sh\nexit 0\n"));
            match written {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => return false,
                Err(_) => {
                    let _ = std::fs::remove_file(&probe);
                    return false;
                }
            }
            let denied = std::process::Command::new(&probe)
                .status()
                .is_err_and(|error| error.kind() == std::io::ErrorKind::PermissionDenied);
            let _ = std::fs::remove_file(&probe);
            denied
        })
    }

    /// CR 111: a launcher written where nothing may run (a data folder on a
    /// `noexec` mount) fails its preparation, naming it, rather than the
    /// mood request later.
    #[test]
    fn a_launcher_that_cannot_run_fails_its_preparation() {
        let Some(base) = noexec_dir() else {
            eprintln!("skipped: no writable noexec folder here");
            return;
        };
        let dir = Scratch(base.join(format!("music-noexec-{}", std::process::id())));
        let launchers = dir.0.join("launchers");
        let error = stream_launcher(&launcher(&dir.0, "/home"), &launchers).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        let shown = error.to_string();
        assert!(
            shown.contains(&launchers.join("gentle-shell").display().to_string()),
            "{shown}"
        );
        // Unchanged, it is still not one that runs.
        let again = stream_launcher(&launcher(&dir.0, "/home"), &launchers).unwrap_err();
        assert_eq!(again.kind(), std::io::ErrorKind::PermissionDenied);
    }

    /// R3-001: writes overlapping in one process each get their own
    /// temporary file, so none fails because another renamed it away.
    #[test]
    fn overlapping_writes_all_succeed() {
        let dir = scratch("overlap");
        let launchers = dir.0.join("launchers");
        for round in 0..20 {
            let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
            let threads: Vec<_> = (0..8)
                .map(|n| {
                    let barrier = barrier.clone();
                    let launcher = launcher(&dir.0, &format!("/home-{round}-{n}"));
                    let launchers = launchers.clone();
                    std::thread::spawn(move || {
                        barrier.wait();
                        stream_launcher(&launcher, &launchers)
                    })
                })
                .collect();
            for thread in threads {
                thread.join().unwrap().unwrap();
            }
        }
        assert!(temps(&launchers).is_empty());
    }

    /// `count` temporary names a crashed run left (its process id reused by
    /// this one), numbered from 0 as a fresh counter hands them out.
    fn plant_stale(launchers: &Path, count: u32) -> Vec<PathBuf> {
        std::fs::create_dir_all(launchers).unwrap();
        (0..u64::from(count))
            .map(|n| launchers.join(format!(".gentle-shell.{}.{n}.tmp", std::process::id())))
            .inspect(|path| std::fs::write(path, "stale").unwrap())
            .collect()
    }

    /// T9c: a temporary name a crashed run left (its process id reused by
    /// this one) is stepped over, never written into nor removed, up to
    /// `LAUNCHER_TEMP_ATTEMPTS` of them; the counter (its own here, so no
    /// other test moves it) ends past every one.
    #[test]
    fn a_stale_temporary_file_is_stepped_over() {
        let dir = scratch("stale-temp");
        let launchers = dir.0.join("launchers");
        let stale = plant_stale(&launchers, LAUNCHER_TEMP_ATTEMPTS);
        let counter = AtomicU64::new(0);
        let shell =
            stream_launcher_counting(&launcher(&dir.0, "/home"), &launchers, &counter).unwrap();
        let text = std::fs::read_to_string(&shell).unwrap();
        assert!(text.contains("export GENTLE_SHELL_HOME='/home'"), "{text}");
        assert_eq!(
            counter.load(Ordering::Relaxed),
            u64::from(LAUNCHER_TEMP_ATTEMPTS) + 1
        );
        for path in &stale {
            assert_eq!(std::fs::read_to_string(path).unwrap(), "stale");
        }
        assert_eq!(temps(&launchers).len(), stale.len());
    }

    /// One taken name more than it steps over: the write fails as taken,
    /// writing no launcher and touching none of them.
    #[test]
    fn too_many_stale_temporary_files_fail_the_write() {
        let dir = scratch("stale-temps");
        let launchers = dir.0.join("launchers");
        let stale = plant_stale(&launchers, LAUNCHER_TEMP_ATTEMPTS + 1);
        let counter = AtomicU64::new(0);
        let error =
            stream_launcher_counting(&launcher(&dir.0, "/home"), &launchers, &counter).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
        assert!(!launchers.join("gentle-shell").exists());
        for path in &stale {
            assert_eq!(std::fs::read_to_string(path).unwrap(), "stale");
        }
        assert_eq!(temps(&launchers).len(), stale.len());
    }

    /// R3-002: a launcher that can't be put in place leaves no temporary
    /// file behind.
    #[test]
    fn a_failed_write_leaves_no_temporary_file() {
        let dir = scratch("failed");
        let launchers = dir.0.join("launchers");
        // A folder (not empty) where the launcher goes: renaming onto it fails.
        std::fs::create_dir_all(launchers.join("gentle-shell").join("x")).unwrap();
        assert!(stream_launcher(&launcher(&dir.0, "/home"), &launchers).is_err());
        assert!(temps(&launchers).is_empty(), "{:?}", temps(&launchers));
    }

    /// R3-003: the embedded Shell's launcher, or the note saying why it
    /// could not be written; else the launcher found, or the note that
    /// there is none.
    #[test]
    fn the_mood_shell_or_why_not() {
        let dir = scratch("mood");
        let embedded = || Some(launcher(&dir.0, "/home"));
        let none = || -> Option<PathBuf> { panic!("not searched with an embedded Shell") };
        let note = |missing: &str, unwritable: &str| (missing.to_string(), unwritable.to_string());
        let (missing, unwritable) = note("missing", "Couldn't prepare:");
        assert_eq!(
            mood_shell(
                embedded(),
                |_| Ok(PathBuf::from("/launchers/gentle-shell")),
                none,
                missing.clone(),
                unwritable.clone()
            ),
            Ok(PathBuf::from("/launchers/gentle-shell"))
        );
        assert_eq!(
            mood_shell(
                embedded(),
                |_| Err(std::io::Error::other("disk full")),
                none,
                missing.clone(),
                unwritable.clone()
            ),
            Err("Couldn't prepare: disk full".to_string())
        );
        let unwritten = |_: &pi_rpc::EmbeddedLauncher| -> std::io::Result<PathBuf> {
            panic!("nothing to write without an embedded Shell")
        };
        assert_eq!(
            mood_shell(
                None,
                unwritten,
                || Some(PathBuf::from("/bin/gentle-shell")),
                missing.clone(),
                unwritable.clone()
            ),
            Ok(PathBuf::from("/bin/gentle-shell"))
        );
        assert_eq!(
            mood_shell(None, unwritten, || None, missing, unwritable),
            Err("missing".to_string())
        );
    }
}
