//! One user extension's runtime (docs/adr/0005-user-extensions.md): its
//! JavaScript runs in its own QuickJS on its own OS thread, `ext-<id>`, and
//! never on the UI thread. The UI talks to it through [`Extension`], whose
//! every method returns at once: inputs go into a bounded queue (or a
//! latest-value slot), outputs come out of another, and the canvas leaves
//! its latest frame in a slot. A full output queue makes the *extension*
//! wait, never the UI.
//!
//! Every call into the extension (loading `main.js`, a timer, an event, a
//! frame) is billed in its thread's CPU time together with the host work it
//! causes there: checking what it sent, running its promise jobs. The
//! policy (budgets, strikes, throttling, timers, storage limits, notices)
//! is `gentle_core::extensions`; this module only runs it.

mod engine;
mod storage;
#[cfg(test)]
pub(super) mod tests;

use std::collections::{HashMap, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::Thread;
use std::time::{Duration, Instant};

use async_channel::{Receiver, Sender, TrySendError};
use gentle_core::extensions::{
    Budget, CpuShare, DisableReason, Fatal, LogRing, Manifest, Notice, SettingDecl, Supervisor,
    Timers, frame_interval, resolve,
};
use serde_json::{Map, Value, json};

use self::engine::{Drawn, Ended, Engine, Host, Op};
use super::clock;
use crate::shared::backdrop::Frame;

/// Events ([`Input::Command`], [`Input::Action`], [`Input::Dismissed`])
/// waiting for the extension; more are dropped with a log line.
pub const INPUT_QUEUE: usize = 64;
/// Outputs waiting for the UI; past it the extension's thread waits. Also
/// the most effects one call may queue: more are dropped with a log line.
pub const OUTPUT_QUEUE: usize = 256;
/// The longest the extension's thread waits for room in the output queue
/// before it drops what it couldn't hand over (with a log line).
const OUTPUT_WAIT: Duration = Duration::from_secs(2);
/// Storage is saved at most this often while it changes, and on stop.
const SAVE_EVERY: Duration = Duration::from_secs(1);
/// A failed save is tried again after [`SAVE_EVERY`], then twice as long
/// each time up to this.
const SAVE_RETRY_MAX: Duration = Duration::from_secs(30);
/// Notice ids whose current revision is remembered ([`Revisions`]).
const REVISIONS_MAX: usize = 1024;
/// While throttled, how often the thread looks again: [`CpuShare`]'s step.
const THROTTLE_STEP: Duration = Duration::from_millis(100);

/// What [`Extension::start`] needs.
pub struct Start {
    /// The validated manifest: the thread is named for its `id`, and its
    /// `settings` declarations resolve every settings map handed over.
    pub manifest: Manifest,
    /// `main.js`.
    pub code: String,
    /// The extension's host-owned folder (`<app data>/user-extension-data/<id>`):
    /// its storage lives there.
    pub state_dir: PathBuf,
    /// The stored setting values; resolved against the declarations.
    pub settings: Map<String, Value>,
    /// The interface language's code (`gentle.language`).
    pub language: String,
    /// When the app started: `gentle.uptime()` counts from it.
    pub app_start: Instant,
    /// Pinged (never blocking: `try_send` on a capacity-1 channel) whenever
    /// there are outputs to [`Extension::take`] or a new
    /// [`Extension::frame`]; closed once the extension's thread has ended.
    pub wake: Sender<()>,
}

/// What the UI tells the extension ([`Extension::send`]).
#[derive(Clone, Debug, PartialEq)]
pub enum Input {
    /// A manifest command chosen in the palette (`command` event).
    Command { id: String },
    /// An action chosen on notice `notice` (`action` event). `revision` is
    /// the one the notice acted on came with ([`Output::Notice`]).
    Action {
        notice: String,
        revision: u64,
        action: String,
    },
    /// Notice `notice` was closed without an action (`dismissed` event).
    /// `revision` is the one the closed notice came with.
    Dismissed { notice: String, revision: u64 },
    /// New stored setting values (`gentle.settings` and the `settings` event).
    Settings(Map<String, Value>),
    /// The interface language changed (`gentle.language`, `language` event).
    Language(String),
    /// The canvas's size in logical pixels and whether it may move: held
    /// still (`moving: false`, nobody can see it move), it draws one still
    /// frame and then nothing until it moves or its size changes.
    Canvas {
        width: f32,
        height: f32,
        moving: bool,
    },
}

/// What the extension asks of the UI ([`Extension::take`]).
#[derive(Clone, Debug, PartialEq)]
pub enum Output {
    /// Show (or replace) notice `id` under the core's notice policy.
    ///
    /// `revision` names this publication: it differs for every notice this
    /// runtime sends, whatever its id. Keep it with the notice and send it
    /// back in [`Input::Action`] and [`Input::Dismissed`]: an event whose
    /// notice has been replaced since is dropped, however late it arrives.
    Notice {
        id: String,
        revision: u64,
        notice: Notice,
    },
    CloseNotice {
        id: String,
    },
    /// Play the canvas overlay for `ms` milliseconds (from now).
    Overlay {
        ms: u64,
    },
    /// The extension stopped for good; its thread has ended or is ending.
    /// Nothing else follows it.
    Disabled(DisableReason),
    /// A line of the extension's log (also in [`Extension::logs`]).
    Log(String),
}

/// A running extension, owned by the UI. Dropping it stops the extension.
pub struct Extension {
    shared: Arc<Shared>,
    events: Sender<Input>,
    outputs: Receiver<Output>,
    thread: Option<Thread>,
}

/// What the UI and the extension's thread both see.
struct Shared {
    stop: Arc<AtomicBool>,
    frame: Mutex<Option<Arc<Frame>>>,
    logs: Mutex<LogRing>,
    /// The latest settings, language and canvas the UI sent: state, not
    /// events, so the newest replaces any the thread hasn't read yet.
    latest: Mutex<Latest>,
    /// Where tests hold the thread as it waits for room.
    #[cfg(test)]
    output_wait: tests::OutputWait,
}

#[derive(Default)]
struct Latest {
    settings: Option<Map<String, Value>>,
    language: Option<String>,
    canvas: Option<Canvas>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Canvas {
    width: f32,
    height: f32,
    moving: bool,
}

/// A lock that a panicked extension thread can't poison for the UI.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Extension {
    /// Starts the extension's thread and returns at once; `main.js` loads
    /// there. A thread that can't be started reports
    /// [`Output::Disabled`] like a `main.js` that doesn't load.
    pub fn start(start: Start) -> Self {
        let shared = Arc::new(Shared {
            stop: Arc::new(AtomicBool::new(false)),
            frame: Mutex::new(None),
            logs: Mutex::new(LogRing::default()),
            latest: Mutex::new(Latest::default()),
            #[cfg(test)]
            output_wait: tests::OutputWait::default(),
        });
        let (events, events_rx) = async_channel::bounded(INPUT_QUEUE);
        let (outputs_tx, outputs) = async_channel::bounded(OUTPUT_QUEUE);
        let outbox = Outbox {
            tx: outputs_tx.clone(),
            rx: outputs.clone(),
            wake: start.wake.clone(),
            shared: shared.clone(),
        };
        let spawned = std::thread::Builder::new()
            .name(format!("ext-{}", start.manifest.id))
            .spawn(move || run(start, outbox, events_rx));
        let thread = match spawned {
            Ok(handle) => Some(handle.thread().clone()),
            Err(err) => {
                let reason = Fatal::LoadError(format!("its thread could not start: {err}"));
                let _ = outputs_tx.try_send(Output::Disabled(DisableReason::Fatal(reason)));
                None
            }
        };
        Self {
            shared,
            events,
            outputs,
            thread,
        }
    }

    /// Hands `input` over without waiting. Settings, language and canvas
    /// keep only their latest value; an event that finds
    /// [`INPUT_QUEUE`] events waiting is dropped with a log line.
    pub fn send(&self, input: Input) {
        {
            let mut latest = lock(&self.shared.latest);
            match input {
                Input::Settings(values) => latest.settings = Some(values),
                Input::Language(code) => latest.language = Some(code),
                Input::Canvas {
                    width,
                    height,
                    moving,
                } => {
                    latest.canvas = Some(Canvas {
                        width,
                        height,
                        moving,
                    })
                }
                event => {
                    drop(latest);
                    if let Err(TrySendError::Full(event)) = self.events.try_send(event) {
                        lock(&self.shared.logs).push(&format!(
                            "dropped {event:?}: {INPUT_QUEUE} events were already waiting"
                        ));
                    }
                }
            }
        }
        self.wake();
    }

    /// Up to `max` outputs, oldest first, without waiting.
    pub fn take(&self, max: usize) -> Vec<Output> {
        let taken: Vec<Output> = std::iter::from_fn(|| self.outputs.try_recv().ok())
            .take(max)
            .collect();
        if !taken.is_empty() {
            // The thread may be waiting for room.
            self.wake();
        }
        taken
    }

    /// The canvas's latest frame, already checked (shape and point limits,
    /// finite numbers), in the theme backdrop's format.
    pub fn frame(&self) -> Option<Arc<Frame>> {
        lock(&self.shared.frame).clone()
    }

    /// The extension's log, oldest line first.
    pub fn logs(&self) -> Vec<String> {
        lock(&self.shared.logs)
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// Asks the thread to end: a running call is cut off, storage is saved
    /// and the thread exits by itself. Never waits for it.
    pub fn stop(&self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        self.wake();
    }

    fn wake(&self) {
        if let Some(thread) = &self.thread {
            thread.unpark();
        }
    }
}

impl Drop for Extension {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The thread's side of the outputs.
struct Outbox {
    tx: Sender<Output>,
    /// To empty the queue when the extension is disabled.
    rx: Receiver<Output>,
    wake: Sender<()>,
    shared: Arc<Shared>,
}

impl Outbox {
    fn stopping(&self) -> bool {
        self.shared.stop.load(Ordering::Relaxed)
    }

    fn ping(&self) {
        let _ = self.wake.try_send(());
    }

    /// Hands `outputs` over, waiting (unbilled, on this thread) while the
    /// queue is full: up to [`OUTPUT_WAIT`] for room, then the rest are
    /// dropped with a log line. Returns how many, from the first, were
    /// handed over.
    fn deliver(&self, outputs: Vec<Output>) -> usize {
        if outputs.is_empty() {
            return 0;
        }
        let mut delivered = 0;
        let since = Instant::now();
        let mut outputs = VecDeque::from(outputs);
        while let Some(output) = outputs.pop_front() {
            match self.tx.try_send(output) {
                Ok(()) => delivered += 1,
                Err(TrySendError::Closed(_)) => return delivered,
                Err(TrySendError::Full(output)) => {
                    outputs.push_front(output);
                    self.ping();
                    let waited = since.elapsed();
                    if self.stopping() {
                        return delivered;
                    }
                    if waited >= OUTPUT_WAIT {
                        lock(&self.shared.logs).push(&format!(
                            "dropped {} outputs: the app took none for {} s",
                            outputs.len(),
                            OUTPUT_WAIT.as_secs()
                        ));
                        break;
                    }
                    #[cfg(test)]
                    self.shared.output_wait.pass();
                    // `Extension::take` wakes this thread when it makes room.
                    std::thread::park_timeout(OUTPUT_WAIT - waited);
                }
            }
        }
        self.ping();
        delivered
    }

    /// The extension is off: what it queued is discarded, its frame is
    /// gone, and `reason` is the last output.
    fn disable(&self, reason: DisableReason) {
        while self.rx.try_recv().is_ok() {}
        *lock(&self.shared.frame) = None;
        let _ = self.tx.try_send(Output::Disabled(reason));
        self.ping();
    }
}

/// The thread's body: a panic anywhere in it disables the extension.
fn run(start: Start, outbox: Outbox, events: Receiver<Input>) {
    let ran = catch_unwind(AssertUnwindSafe(|| {
        if let Some(mut worker) = Worker::new(start, &outbox, events) {
            worker.run();
        }
    }));
    if let Err(panic) = ran {
        let message = panic
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| panic.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "unknown panic".to_string());
        outbox.disable(DisableReason::Fatal(Fatal::Panic(message)));
    }
}

/// The revision of the latest publication of each notice id that reached the
/// output queue: an event naming an earlier one is for a notice since
/// replaced.
///
/// Closing a notice changes nothing here, so an action chosen just before
/// the extension closed it still arrives. An extension may publish any number
/// of ids, so past [`REVISIONS_MAX`] the one published longest ago is
/// forgotten, and events for a forgotten id pass: a notice still on screen
/// never loses its events.
#[derive(Default)]
struct Revisions {
    /// The last one given out.
    last: u64,
    current: HashMap<String, u64>,
}

impl Revisions {
    fn next(&mut self) -> u64 {
        self.last += 1;
        self.last
    }

    fn delivered(&mut self, id: String, revision: u64) {
        self.current.insert(id, revision);
        if self.current.len() > REVISIONS_MAX
            && let Some(&oldest) = self.current.values().min()
        {
            self.current.retain(|_, r| *r != oldest);
        }
    }

    fn replaced(&self, id: &str, revision: u64) -> bool {
        self.current.get(id).is_some_and(|r| *r != revision)
    }
}

/// The canvas overlay playing: how long it lasts and when it started on
/// the app clock. It starts when its canvas first has an area after
/// `play`, so an overlay the host keeps waiting (another extension's
/// plays) loses none of its time.
struct Overlay {
    length: Duration,
    started: Option<Duration>,
}

impl Overlay {
    fn ends(&self) -> Option<Duration> {
        self.started.map(|started| started + self.length)
    }
}

struct Worker<'a> {
    outbox: &'a Outbox,
    events: Receiver<Input>,
    engine: Engine,
    decls: Vec<SettingDecl>,
    state_dir: PathBuf,
    /// Saving is off: a storage file couldn't be read or set aside.
    keep_file: bool,
    /// The soonest the next save may run: [`SAVE_EVERY`] after the last
    /// one, or the wait after a failure.
    next_save: Duration,
    /// The wait after the last failed save; zero once one succeeds.
    retry: Duration,
    app_start: Instant,
    supervisor: Supervisor,
    share: CpuShare,
    /// Timers taken as due but not yet run (the share was over).
    due: VecDeque<u64>,
    canvas: Canvas,
    overlay: Option<Overlay>,
    /// The soonest the next moving frame may be drawn: [`frame_interval`]
    /// after the last one, whatever overlay or canvas it was for.
    next_frame: Duration,
    revisions: Revisions,
    /// The size a still frame was drawn at, while held still.
    still: Option<(f32, f32)>,
    /// It stopped for good.
    disabled: bool,
}

/// What a call was, for the log and the budget.
#[derive(Clone, Copy)]
enum Call<'a> {
    Load,
    Timer,
    Event(&'a str),
    Jobs,
    Draw,
}

impl Call<'_> {
    fn budget(self) -> Budget {
        match self {
            Call::Load => Budget::Load,
            Call::Draw => Budget::Draw,
            _ => Budget::Handler,
        }
    }

    fn name(self) -> String {
        match self {
            Call::Load => "main.js".to_string(),
            Call::Timer => "a timer".to_string(),
            Call::Event(name) => format!("the {name} handler"),
            Call::Jobs => "promise jobs".to_string(),
            Call::Draw => "the canvas".to_string(),
        }
    }
}

impl<'a> Worker<'a> {
    /// Reads the storage and loads `main.js`; `None` when it didn't load
    /// (disabled). A stop that came meanwhile is left to [`Worker::run`],
    /// which saves what `main.js` stored.
    fn new(start: Start, outbox: &'a Outbox, events: Receiver<Input>) -> Option<Self> {
        let loaded = storage::load(&start.state_dir);
        let host = Host::new(start.app_start, loaded.map);
        let engine = match Engine::new(host, outbox.shared.stop.clone()) {
            Ok(engine) => engine,
            Err(err) => {
                outbox.disable(DisableReason::Fatal(Fatal::LoadError(err)));
                return None;
            }
        };
        let decls = start.manifest.settings;
        let settings = resolve(&decls, &Value::Object(start.settings));
        let mut worker = Self {
            outbox,
            events,
            engine,
            decls,
            state_dir: start.state_dir,
            keep_file: loaded.keep_file,
            next_save: SAVE_EVERY,
            retry: Duration::ZERO,
            app_start: start.app_start,
            supervisor: Supervisor::new(clock::resolution()),
            share: CpuShare::default(),
            due: VecDeque::new(),
            canvas: Canvas::default(),
            overlay: None,
            next_frame: Duration::ZERO,
            revisions: Revisions::default(),
            still: None,
            disabled: false,
        };
        let mut lines = Vec::new();
        if let Some(problem) = loaded.problem {
            worker.log(&mut lines, problem);
        }
        outbox.deliver(lines);
        let (code, language) = (start.code, start.language);
        worker.call(Call::Load, |engine| {
            engine.load(&code, &settings, &language)
        });
        (!worker.disabled).then_some(worker)
    }

    fn now(&self) -> Duration {
        self.app_start.elapsed()
    }

    fn run(&mut self) {
        while !self.outbox.stopping() && !self.disabled {
            self.read_canvas();
            let now = self.now();
            let throttled = self.share.throttled(now);
            if !throttled {
                self.step(now);
            }
            if self.disabled {
                return;
            }
            self.save(false);
            // Waiting for room in the output queue may have taken the
            // wake `stop` sent.
            if self.outbox.stopping() {
                break;
            }
            match self.next_wake(throttled) {
                Some(at) => std::thread::park_timeout(at.saturating_sub(self.now())),
                None => std::thread::park(),
            }
        }
        if !self.disabled {
            self.save(true);
        }
    }

    /// The UI's latest canvas: a new size or holding still draws a still
    /// frame again; moving again draws once the last frame's wait is over.
    fn read_canvas(&mut self) {
        let Some(canvas) = lock(&self.outbox.shared.latest).canvas.take() else {
            return;
        };
        if canvas != self.canvas {
            self.still = None;
        }
        self.canvas = canvas;
    }

    /// Runs what is due, in order, while the CPU share allows: new settings
    /// and language (looked at again before each queued event), queued
    /// events, leftover promise jobs, due timers, the next frame.
    fn step(&mut self, now: Duration) {
        while self.may_call() {
            // State that arrived during the last event comes before the next.
            self.apply_state();
            if !self.may_call() {
                break;
            }
            let Ok(event) = self.events.try_recv() else {
                break;
            };
            if let Input::Action {
                notice, revision, ..
            }
            | Input::Dismissed { notice, revision } = &event
                && self.revisions.replaced(notice, *revision)
            {
                continue;
            }
            let (name, payload) = match event {
                Input::Command { id } => ("command", json!({ "id": id })),
                Input::Action { notice, action, .. } => {
                    ("action", json!({ "notice": notice, "action": action }))
                }
                Input::Dismissed { notice, .. } => ("dismissed", json!({ "notice": notice })),
                // State goes through `Latest`, never this queue.
                Input::Settings(_) | Input::Language(_) | Input::Canvas { .. } => continue,
            };
            self.call(Call::Event(name), |engine| engine.emit(name, &payload));
        }
        if self.may_call() && self.engine.jobs_pending() {
            self.call(Call::Jobs, Engine::jobs);
        }
        let due = self.engine.host.borrow_mut().timers.take_due(now);
        // A repeating timer still waiting from an earlier turn keeps its
        // one place: missed ticks aren't replayed.
        for id in due {
            if !self.due.contains(&id) {
                self.due.push_back(id);
            }
        }
        while self.may_call() {
            let Some(id) = self.due.pop_front() else {
                break;
            };
            self.call(Call::Timer, |engine| engine.fire(id));
        }
        let now = self.now();
        self.expire_overlay(now);
        if self.may_call() && self.frame_due(now) {
            self.draw(now);
        }
    }

    /// Starts an overlay once its canvas has an area, then drops it when it
    /// has ended. Runs no JS, so it isn't held back while throttled.
    fn expire_overlay(&mut self, now: Duration) {
        let area = self.canvas.width >= 1. && self.canvas.height >= 1.;
        if let Some(overlay) = self
            .overlay
            .as_mut()
            .filter(|o| area && o.started.is_none())
        {
            overlay.started = Some(now);
        }
        if self
            .overlay
            .as_ref()
            .and_then(Overlay::ends)
            .is_some_and(|ends| now >= ends)
        {
            self.overlay = None;
            self.still = None;
        }
    }

    /// New settings, then a new language, each while the extension may be
    /// called, until neither changed again during those calls; what can't
    /// run yet stays in its latest-value slot.
    fn apply_state(&mut self) {
        loop {
            let settings = self
                .may_call()
                .then(|| lock(&self.outbox.shared.latest).settings.take())
                .flatten();
            let ran_settings = settings.is_some();
            if let Some(values) = settings {
                let values = resolve(&self.decls, &Value::Object(values));
                self.call(Call::Event("settings"), |engine| engine.settings(&values));
            }
            let language = self
                .may_call()
                .then(|| lock(&self.outbox.shared.latest).language.take())
                .flatten();
            let ran_language = language.is_some();
            if let Some(code) = language {
                self.call(Call::Event("language"), |engine| engine.language(&code));
            }
            if !ran_settings && !ran_language {
                return;
            }
        }
    }

    /// Not stopping, not disabled and within the CPU share.
    fn may_call(&self) -> bool {
        !self.disabled && !self.outbox.stopping() && !self.share.throttled(self.now())
    }

    /// An overlay plays on a canvas with an area.
    fn showing(&self) -> bool {
        self.overlay.is_some() && self.canvas.width >= 1. && self.canvas.height >= 1.
    }

    fn frame_due(&self, now: Duration) -> bool {
        self.showing()
            && if self.canvas.moving {
                now >= self.next_frame
            } else {
                self.still != Some((self.canvas.width, self.canvas.height))
            }
    }

    fn draw(&mut self, now: Duration) {
        let Some(overlay) = &self.overlay else { return };
        let t = now
            .saturating_sub(overlay.started.unwrap_or(now))
            .as_secs_f64();
        let Canvas {
            width,
            height,
            moving,
        } = self.canvas;
        let mut drawn: Drawn = None;
        let cost = self.call(Call::Draw, |engine| {
            let (ended, frame) = engine.draw((width, height), t, moving);
            drawn = frame;
            ended
        });
        if moving {
            self.next_frame = self.now() + frame_interval(cost);
        } else {
            self.still = Some((width, height));
        }
        if self.disabled {
            return;
        }
        match drawn {
            Some(Ok((commands, points))) => {
                *lock(&self.outbox.shared.frame) = Some(Arc::new(Frame {
                    commands,
                    points,
                    image: None,
                    patches: Vec::new(),
                    size: (width, height),
                    follows: false,
                    rosefall: false,
                    at: Instant::now(),
                }));
                self.outbox.ping();
            }
            Some(Err(problem)) => {
                let mut lines = Vec::new();
                self.log(&mut lines, format!("frame rejected: {problem}"));
                self.outbox.deliver(lines);
            }
            None => {}
        }
    }

    /// When the loop has something to do next: JS work (held back while
    /// throttled), a canvas the UI sent, the overlay's end, a storage save.
    /// An overlay that already ended is dropped first, so its end is never
    /// a wake in the past (a throttled turn skips [`Self::step`]).
    fn next_wake(&mut self, throttled: bool) -> Option<Duration> {
        let now = self.now();
        self.expire_overlay(now);
        let pending =
            !self.due.is_empty() || !self.events.is_empty() || self.engine.jobs_pending() || {
                let latest = lock(&self.outbox.shared.latest);
                latest.settings.is_some() || latest.language.is_some()
            };
        let mut work = [
            pending.then_some(now),
            self.engine.host.borrow().timers.next_due(),
            if self.canvas.moving {
                self.showing().then_some(self.next_frame)
            } else {
                self.frame_due(now).then_some(now)
            },
        ]
        .into_iter()
        .flatten()
        .min();
        if throttled {
            work = work.map(|at| at.max(now + THROTTLE_STEP));
        }
        // Reading it runs no JS: not held back.
        let canvas = lock(&self.outbox.shared.latest)
            .canvas
            .is_some()
            .then_some(now);
        let save = (self.engine.host.borrow().dirty && !self.keep_file).then_some(self.next_save);
        [
            work,
            canvas,
            self.overlay.as_ref().and_then(Overlay::ends),
            save,
        ]
        .into_iter()
        .flatten()
        .min()
    }

    /// One call into the extension, billed: `body` runs it, then what it
    /// queued is taken and parsed, all on this thread's CPU clock against
    /// the call's deadline. The outputs are then handed over (unbilled), or
    /// the extension is disabled. Returns the CPU time the call took.
    fn call(&mut self, call: Call<'_>, body: impl FnOnce(&Engine) -> Ended) -> Duration {
        let budget = call.budget();
        let started = clock::thread_cpu_now();
        self.engine.arm(started + self.supervisor.deadline(budget));
        let ended = body(&self.engine);
        self.engine.arm(Duration::MAX);
        let mut outputs = Vec::new();
        self.take_effects(&mut outputs);
        let cost = clock::thread_cpu_now().saturating_sub(started);
        let at = self.now();
        self.share.record(at, cost);
        let fatal = match ended {
            Ended::Stopped => return cost,
            Ended::OutOfMemory => Some(Fatal::OutOfMemory),
            Ended::Threw(message) if budget == Budget::Load => Some(Fatal::LoadError(message)),
            Ended::Threw(message) => {
                self.log(&mut outputs, format!("{}: {message}", call.name()));
                None
            }
            Ended::Interrupted => {
                self.log(
                    &mut outputs,
                    format!(
                        "{} was stopped after {} ms of CPU (its budget is {} ms)",
                        call.name(),
                        cost.as_millis(),
                        budget.limit().as_millis()
                    ),
                );
                None
            }
            Ended::Done => None,
        };
        let reason = fatal
            .map(DisableReason::Fatal)
            .or_else(|| self.supervisor.record(at, budget, cost));
        match reason {
            Some(reason) => self.disable(reason),
            None => self.deliver(outputs),
        }
        cost
    }

    /// Hands `outputs` over. A notice counts as published only once it is
    /// handed over: one that was dropped replaced nothing on screen.
    fn deliver(&mut self, outputs: Vec<Output>) {
        let notices: Vec<(usize, String, u64)> = outputs
            .iter()
            .enumerate()
            .filter_map(|(i, output)| match output {
                Output::Notice { id, revision, .. } => Some((i, id.clone(), *revision)),
                _ => None,
            })
            .collect();
        let delivered = self.outbox.deliver(outputs);
        for (i, id, revision) in notices {
            if i < delivered {
                self.revisions.delivered(id, revision);
            }
        }
    }

    /// Turns what the call queued into outputs.
    fn take_effects(&mut self, outputs: &mut Vec<Output>) {
        let (effects, dropped) = {
            let mut host = self.engine.host.borrow_mut();
            (
                std::mem::take(&mut host.effects),
                std::mem::take(&mut host.dropped),
            )
        };
        for op in effects {
            match op {
                Op::Notify { id, notice } => outputs.push(Output::Notice {
                    id,
                    revision: self.revisions.next(),
                    notice,
                }),
                Op::CloseNotice(id) => outputs.push(Output::CloseNotice { id }),
                Op::Overlay(ms) => {
                    let length = js_delay(ms);
                    self.overlay = Some(Overlay {
                        length,
                        started: None,
                    });
                    // `next_frame` stays: at most a second away, and past
                    // when nothing was drawn lately.
                    self.still = None;
                    outputs.push(Output::Overlay {
                        ms: length.as_millis() as u64,
                    });
                }
                Op::Log(line) => self.log(outputs, line),
                // Answered during the call; never queued.
                Op::StorageGet(_)
                | Op::StorageSet(..)
                | Op::StorageRemove(_)
                | Op::TimerAdd { .. }
                | Op::TimerCancel(_)
                | Op::Uptime => {}
            }
        }
        if dropped > 0 {
            self.log(
                outputs,
                format!(
                    "dropped {dropped} notices, logs or plays: more than {OUTPUT_QUEUE} in one call"
                ),
            );
        }
    }

    /// Adds `line` to the log and to `outputs`, as the log keeps it.
    fn log(&self, outputs: &mut Vec<Output>, line: String) {
        let mut logs = lock(&self.outbox.shared.logs);
        logs.push(&line);
        if let Some(kept) = logs.lines().last() {
            outputs.push(Output::Log(kept.to_string()));
        }
    }

    /// Saves the storage when it changed: at most once per
    /// [`SAVE_EVERY`], or now when `now` (stopping). A failure goes to the
    /// log and keeps the changes, tried again after [`SAVE_EVERY`], then
    /// twice as long each time up to [`SAVE_RETRY_MAX`].
    fn save(&mut self, now: bool) {
        let at = self.now();
        if self.keep_file || !self.engine.host.borrow().dirty || !now && at < self.next_save {
            return;
        }
        let saved = storage::save(&self.state_dir, &self.engine.host.borrow().storage);
        let err = match saved {
            Ok(()) => {
                self.engine.host.borrow_mut().dirty = false;
                self.retry = Duration::ZERO;
                self.next_save = at + SAVE_EVERY;
                return;
            }
            Err(err) => err,
        };
        self.retry = (self.retry * 2).clamp(SAVE_EVERY, SAVE_RETRY_MAX);
        self.next_save = at + self.retry;
        let mut lines = Vec::new();
        if now {
            // Stopping: the last try. The log keeps it for Configuration.
            self.log(&mut lines, format!("storage could not be saved: {err}"));
        } else {
            let again = self.retry.as_secs();
            self.log(
                &mut lines,
                format!("storage could not be saved: {err}; trying again in {again} s"),
            );
            self.outbox.deliver(lines);
        }
    }

    /// Off for good: storage saved, timers and queued outputs dropped, the
    /// reason the last output.
    fn disable(&mut self, reason: DisableReason) {
        self.disabled = true;
        self.save(true);
        self.engine.host.borrow_mut().timers = Timers::default();
        self.due.clear();
        self.overlay = None;
        self.outbox.disable(reason);
    }
}

/// `ms` from JS as a duration, clamped as timers are (10 ms to about 24.8
/// days; NaN as 10 ms), so no JS number can make it overflow.
fn js_delay(ms: f64) -> Duration {
    let mut once = Timers::default();
    let _ = once.add(Duration::ZERO, ms, false);
    once.next_due().unwrap_or_default()
}
