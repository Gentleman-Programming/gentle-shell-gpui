//! The dictation supervisor: one per server, shared by the relay
//! (`host.rs`) and, later, phone access. It keeps the settings
//! (`<state>/dictation.json`, changed only under its lock), the model's
//! worker (`worker.rs`, a child process), when the model was last used,
//! and the downloads it runs on (`fetch.rs`).
//!
//! - **Loading.** [`Dictation::preload`] starts loading in the background
//!   and returns at once (called when recording starts); a transcription
//!   that finds the model loading waits for the load, however long it
//!   takes (a first GPU load on a cold driver cache can take most of a
//!   minute; a load gets [`LOAD_TIMEOUT`]). The engine is downloaded before
//!   the first load if it isn't there; a model must have been downloaded,
//!   and one that wasn't is named.
//! - **One at a time.** A transcription takes the worker for itself: the
//!   next one waits, [`MAX_WAITING`] at most (more are told dictation is
//!   busy), and one whose client has gone is dropped as soon as the server
//!   says a client left ([`Dictation::client_left`]) or when its turn
//!   comes; a check of the client that panics counts as the client gone.
//!   One given a time for its turn (phone access) that still waits then is
//!   told it took too long ([`LATE`]); once its run starts, that time no
//!   longer counts (nor for its reload on the CPU after a lost GPU).
//!   Each gets 30 s plus three times the audio's length; a worker that
//!   doesn't answer in time is killed, and the next transcription starts a
//!   new one. A run the worker answered with an error leaves it in use.
//! - **One worker.** A new worker starts only once the last one is gone
//!   (killed and reaped, even one stuck in a driver that a thread of its
//!   own waits for, however it was stopped first), so two models never
//!   fill memory at once. A worker still there after its kill is stuck:
//!   while no model is loaded or loading, the status says the engine
//!   failed because of it, until it is reaped (which is told, and lifts a
//!   failure that blamed it); a load waits for it a short grace
//!   ([`Parts::stuck_grace`], so a slow teardown is no failure), then fails
//!   saying so instead of waiting for ever; the CPU's reload after a lost
//!   GPU too. Listing the devices starts a worker only when none is alive:
//!   while a model loads or is loaded, its worker's list stands, and a
//!   load that fails meanwhile is followed by a listing of its own, on a
//!   thread of its own, which never downloads the engine; why it fails is
//!   told to who asked (and logged), never changing how the engine stands.
//!   While another worker holds the place, listing says which (a run left
//!   going, another listing, a worker ending, or one stuck).
//! - **Locks.** The supervisor's lock comes before the server's: a
//!   client's `gone` check (which reads the server's clients) runs under
//!   it, so the server never calls dictation while it holds its own state
//!   lock, and the listener is told with no lock of the supervisor held.
//! - **Unloading.** The worker is killed (so every byte the model held is
//!   freed) once it has been idle as long as `unloadAfter` says (checked
//!   every [`CHECK_EVERY`], never while loading or transcribing), when a
//!   setting it was loaded with changes (engine, model, device), or when a
//!   client asks: a worker still loading is killed at once, one
//!   transcribing when its run ends. A worker that crashes leaves the
//!   engine failed, saying why; one found dead while idle (by the idle
//!   check, or by the next transcription, which then starts a new one) as
//!   well. A transcription never fails for another one's crash: who was
//!   waiting starts a new worker.
//! - **The CPU instead of a lost GPU.** A run the GPU's backend fails (a
//!   device lost after the warm-up) loads the model again on the CPU, once,
//!   and runs it there; `loaded.fallback` says why. That run keeps its
//!   place: it is never told dictation is busy, and it runs before anyone
//!   who waited meanwhile. The model runs there until a setting it was
//!   loaded with changes or a client unloads it.
//! - **Downloads** run one at a time on a thread of their own; asking for a
//!   target already queued or under way joins it. Deleting a model is
//!   refused while it is loaded or loading; its download, queued or under
//!   way, is stopped first, so a download never brings back a model that
//!   was deleted, and while it is being deleted it can neither be loaded
//!   nor downloaded again.
//! - **Preferred languages.** A transcription detecting its language
//!   (no `language` asked for nor set) hands the worker the settings'
//!   `preferredLanguages` when a hint changes what its model writes, which
//!   it chooses among with the language identification model
//!   ([`catalog::LANGID`]) once that is here. Only then is that model
//!   used: preferred languages set for a model a hint changes fetch it in
//!   the background (on the change, or after the engine on a load) when it
//!   is missing; a worker is started with it (loading it with the model)
//!   only while preferred languages are set, and a run with preferred
//!   languages carries it, so a worker started before they were set, or
//!   before it arrived, loads it at that run, once (see the worker for
//!   that cost). Until it is here, whole, runs and workers aren't handed
//!   its path and detect as with none preferred. The status says what
//!   the loaded model can do with languages (`capabilities`;
//!   identification fails for the worker's life
//!   when it couldn't load it, saying why in `langid.error`, and the next
//!   worker tries again) and lists the identification model (`langid`). It
//!   is deleted like a model, by its id: refused while a worker was given
//!   it (at start, or from the moment a run carrying it takes the worker,
//!   and while a run an unload left going holds it), and clearing the
//!   preferred languages with it (else the next load would fetch it
//!   again), which come back if its file can't be removed. While it is
//!   being deleted, no run nor worker is handed it, even with preferred
//!   languages set again meanwhile: they detect as with none preferred.
//! - **Stopping.** [`Dictation::shutdown`] kills the worker, even one
//!   transcribing (an unload or a change left running too) or listing the
//!   devices, tells whoever waits, and nothing loads after it.
//!
//! Every change of state is told to [`Dictation::listen`]'s listener: the
//! server sends it to this machine's clients.

use std::collections::VecDeque;
use std::ops::{Deref, DerefMut};
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError, Weak, mpsc};
use std::time::{Duration, Instant};

use anyhow::Result;
use pi_rpc::remote::dictation::{
    CatalogEntry, Device, DeviceStatus, DictationSettings, DictationStatus, DictationText,
    DownloadStatus, Engine as EngineKind, EngineState, LangidStatus, LanguageAbilities,
    LoadedStatus, MAX_AUDIO_SAMPLES, SAMPLE_RATE, Style, UnloadAfter,
};
use serde_json::Value;

use super::catalog::{self, Model, NativeBundle};
use super::fetch::{self, FetchError, Progress};
use super::worker::{
    self, BackendFailure, EngineDevice, Killer, LangidNews, Loaded, WorkerProcess,
};

/// What the Gentle Shell voice engine answers until it exists.
const NOT_YET: &str = "the gentle-voice engine is not available yet; choose transcribe-cpp";

/// What everyone is told once the server stops.
pub(crate) const STOPPING: &str = "the server is stopping";

/// What a transcription past [`MAX_WAITING`] is told.
pub(crate) const BUSY: &str = "dictation is busy, try again";

/// What a transcription still waiting for its turn past the time it was
/// given is told.
pub(crate) const LATE: &str = "dictation took too long to start; try again";

/// What a transcription whose client left is told (nobody hears it).
const GONE: &str = "the client that asked is gone";

/// What listing the devices is told while the last worker is still being
/// killed and reaped.
const STILL_ENDING: &str = "the last dictation worker is still ending; try again";

/// What listing the devices is told while a run an unload or a change left
/// going still holds the last worker.
const STILL_RUNNING: &str =
    "a transcription is still finishing on the last dictation worker; try again once it ends";

/// What listing the devices is told while another listing's worker runs.
const STILL_LISTING: &str = "the devices are being listed already; try again once that ends";

/// What deleting the language identification model is told while a worker
/// was given it.
const LANGID_IN_USE: &str = "the language identification model is in use; unload the model first";

/// What a listing after a failed load is told when the engine isn't there
/// (it is never downloaded for it).
const NO_ENGINE: &str = "the transcribe.cpp engine is not downloaded, so the devices can't be \
                         listed; it comes with a model's download";

/// How long a worker has to load its model and warm it up: a first GPU run
/// on a cold driver cache has taken 47 s in a debug build.
pub const LOAD_TIMEOUT: Duration = Duration::from_secs(300);

/// How often an idle model is checked for unloading.
pub const CHECK_EVERY: Duration = Duration::from_secs(15);

/// A transcription's time on top of three times its audio's length.
const RUN_BASE: Duration = Duration::from_secs(30);

/// The most transcriptions waiting for the worker at once.
pub const MAX_WAITING: usize = 4;

/// How often a download's progress is told.
const PROGRESS_EVERY: Duration = Duration::from_millis(250);

/// Something dictation downloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// The transcribe.cpp engine for this platform.
    Native,
    Model(&'static Model),
}

impl Target {
    /// As `download.target` names it.
    fn name(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Model(model) => model.id,
        }
    }

    /// As people know it.
    fn label(self) -> &'static str {
        match self {
            Self::Native => "the transcribe.cpp engine",
            Self::Model(model) => model.label,
        }
    }

    /// Its pinned size; 0 where there is no engine for this platform.
    fn bytes(self) -> u64 {
        match self {
            Self::Native => catalog::native_lane().map_or(0, |bundle| bundle.bytes),
            Self::Model(model) => model.bytes,
        }
    }
}

/// Downloads `target` into the state folder.
pub type Fetch =
    Box<dyn Fn(&Path, Target, Progress<'_>, &AtomicBool) -> Result<(), FetchError> + Send + Sync>;

/// The program a worker is started as, before its arguments.
pub type Program = Box<dyn Fn() -> Result<Command> + Send + Sync>;

/// Told how a download ended.
pub type Done = Box<dyn FnOnce(Result<(), String>) + Send>;

/// Told every change of state.
type Listener = Box<dyn Fn(&DictationStatus) + Send + Sync>;

/// What the supervisor runs: the real ones ([`Parts::real`]), or stand-ins
/// in tests (a shell script as the worker, no network, short minutes).
pub struct Parts {
    pub program: Program,
    pub fetch: Fetch,
    /// One minute of `unloadAfter`.
    pub minute: Duration,
    /// How often an idle model is checked.
    pub check: Duration,
    /// How long a worker has to load its model, and to list the devices.
    pub load_timeout: Duration,
    /// A transcription's time on top of three times its audio's length.
    pub run_base: Duration,
    /// The engine built for this platform; `None` where there is none.
    pub native: Option<&'static NativeBundle>,
    /// How long a load waits for a worker still there after its kill.
    pub stuck_grace: Duration,
}

impl Parts {
    /// This server as the worker, downloads from the pinned addresses.
    pub fn real() -> Self {
        Self {
            program: Box::new(worker::this_program),
            fetch: Box::new(fetch_target),
            minute: Duration::from_secs(60),
            check: CHECK_EVERY,
            load_timeout: LOAD_TIMEOUT,
            run_base: RUN_BASE,
            native: catalog::native_lane(),
            stuck_grace: Duration::from_secs(10),
        }
    }
}

/// Download `target` from its pinned address.
fn fetch_target(
    state: &Path,
    target: Target,
    progress: Progress<'_>,
    cancel: &AtomicBool,
) -> Result<(), FetchError> {
    match target {
        Target::Native => {
            let bundle = native_bundle(catalog::native_lane()).map_err(FetchError::Failed)?;
            fetch::ensure_native(state, bundle, progress, cancel).map(drop)
        }
        Target::Model(model) => fetch::ensure_model(state, model, progress, cancel).map(drop),
    }
}

/// `bundle`, or why this platform has none.
fn native_bundle(bundle: Option<&'static NativeBundle>) -> Result<&'static NativeBundle, String> {
    bundle.ok_or_else(|| {
        format!(
            "transcribe.cpp has no engine for {} {}",
            std::env::consts::OS,
            std::env::consts::ARCH
        )
    })
}

/// The models offered, as `dictation_catalog` lists them. Every model that
/// takes a language hint can prefer languages: the identification model
/// runs beside any of them.
pub fn catalog() -> Vec<CatalogEntry> {
    catalog::MODELS
        .iter()
        .map(|model| CatalogEntry {
            id: model.id.into(),
            label: model.label.into(),
            bytes: model.bytes,
            wer_centi: model.wer_centi,
            languages: model
                .languages
                .iter()
                .map(|code| code.to_string())
                .collect(),
            license: model.license.into(),
            language_hint: model.language_hint,
            language_id: model.language_hint,
        })
        .collect()
}

/// What the model `id`, loaded advertising `languages` as the codes a hint
/// may name, can do with languages; identification needs its model here
/// (`langid`) and a worker that could load it (`langid_failed` says it
/// couldn't).
fn abilities(
    id: &str,
    languages: &[String],
    langid: bool,
    langid_failed: bool,
) -> LanguageAbilities {
    let language_hint =
        !languages.is_empty() && catalog::model(id).is_some_and(|model| model.language_hint);
    LanguageAbilities {
        language_hint,
        language_id: language_hint && langid && !langid_failed,
    }
}

/// Why the worker that loaded `loaded` can't identify languages, if it
/// said so.
fn langid_error(loaded: &Loaded) -> Option<&str> {
    match &loaded.langid {
        Some(LangidNews::Failed(why)) => Some(why),
        Some(LangidNews::Ready(_)) | None => None,
    }
}

/// How many workers are alive (none or one): a load waits for the last
/// one to be gone before it starts its own, and for one stuck after its
/// kill only its `grace`.
struct Alive {
    slot: Mutex<Slot>,
    changed: Condvar,
    /// How long after a worker is marked stuck a load still waits for it.
    grace: Duration,
    /// Told the process id of a stuck worker once it is reaped, with no
    /// lock held.
    unstuck: OnceLock<Box<dyn Fn(u32) + Send + Sync>>,
}

#[derive(Default)]
struct Slot {
    alive: usize,
    /// The worker alive, once it is still there after its kill (stuck in a
    /// driver), until it is reaped.
    stuck: Option<Stuck>,
}

#[derive(Clone, Copy)]
struct Stuck {
    pid: u32,
    since: Instant,
}

/// Why no worker could be counted.
#[derive(Debug, PartialEq, Eq)]
enum Held {
    /// The server stops.
    Stopping,
    /// The worker alive is stuck after its kill: this process id.
    Stuck(u32),
    /// A worker is alive (only [`Alive::try_claim`] says so).
    Busy,
}

impl Alive {
    fn new(grace: Duration) -> Self {
        Self {
            slot: Mutex::default(),
            changed: Condvar::new(),
            grace,
            unstuck: OnceLock::new(),
        }
    }

    fn slot(&self) -> MutexGuard<'_, Slot> {
        self.slot.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The process id of the worker stuck after its kill, if one is.
    fn stuck(&self) -> Option<u32> {
        self.slot().stuck.map(|stuck| stuck.pid)
    }

    /// Wait until no worker is alive and count one. A worker that is, or
    /// turns out, stuck after its kill is waited for only until its grace
    /// (from when it was marked) ends: a slow teardown ends within it, but
    /// how long a stuck one stays is anyone's guess.
    fn claim(&self, stopping: &AtomicBool) -> Result<(), Held> {
        let mut slot = self.slot();
        loop {
            if stopping.load(Ordering::SeqCst) {
                return Err(Held::Stopping);
            }
            if slot.alive == 0 {
                slot.alive = 1;
                return Ok(());
            }
            slot = match slot.stuck {
                Some(stuck) => {
                    let left = (stuck.since + self.grace).saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return Err(Held::Stuck(stuck.pid));
                    }
                    self.changed
                        .wait_timeout(slot, left)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0
                }
                None => self
                    .changed
                    .wait(slot)
                    .unwrap_or_else(PoisonError::into_inner),
            };
        }
    }

    /// Count one if no worker is alive, without waiting.
    fn try_claim(&self, stopping: &AtomicBool) -> Result<(), Held> {
        let mut slot = self.slot();
        if stopping.load(Ordering::SeqCst) {
            return Err(Held::Stopping);
        }
        if slot.alive != 0 {
            return Err(slot
                .stuck
                .map_or(Held::Busy, |stuck| Held::Stuck(stuck.pid)));
        }
        slot.alive = 1;
        Ok(())
    }

    /// The worker alive is still there after its kill: whoever waits to
    /// claim is told.
    fn mark_stuck(&self, pid: u32) {
        let mut slot = self.slot();
        slot.stuck = Some(Stuck {
            pid,
            since: Instant::now(),
        });
        self.changed.notify_all();
    }

    /// The worker alive is gone (reaped); one that was stuck is told to
    /// `unstuck`, once this lock is let go.
    fn release(&self) {
        let unstuck = {
            let mut slot = self.slot();
            slot.alive = slot.alive.saturating_sub(1);
            self.changed.notify_all();
            slot.stuck.take()
        };
        if let (Some(stuck), Some(told)) = (unstuck, self.unstuck.get()) {
            told(stuck.pid);
        }
    }

    /// Wake whoever waits to claim, to find the server stopping.
    fn wake(&self) {
        let _slot = self.slot();
        self.changed.notify_all();
    }
}

/// Why no worker can start while the last one, process `pid`, is stuck.
fn stuck_reason(pid: u32) -> String {
    format!(
        "the last dictation worker (process {pid}) is still there after it was killed, \
         stuck in a driver; a new one can start only once it ends: try again later"
    )
}

/// Why `held` keeps a worker from starting; `None` while one is alive.
fn held_reason(held: Held) -> Option<String> {
    match held {
        Held::Stopping => Some(STOPPING.into()),
        Held::Stuck(pid) => Some(stuck_reason(pid)),
        Held::Busy => None,
    }
}

/// A worker counted in [`Alive`] while it lives: dropping it kills it, and
/// lets the next one start once it is reaped (one stuck in a driver keeps
/// its place until the thread that waits for it sees it end, and is
/// marked stuck meanwhile), however it was stopped before.
struct Counted {
    process: WorkerProcess,
    alive: Arc<Alive>,
}

impl Deref for Counted {
    type Target = WorkerProcess;
    fn deref(&self) -> &WorkerProcess {
        &self.process
    }
}

impl DerefMut for Counted {
    fn deref_mut(&mut self) -> &mut WorkerProcess {
        &mut self.process
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        let alive = self.alive.clone();
        self.process
            .stop_then(move || alive.release(), |pid| self.alive.mark_stuck(pid));
    }
}

/// Whether the model is in memory.
enum Engine {
    Unloaded,
    Loading {
        model: &'static str,
        /// The worker's, once it started.
        killer: Option<Killer>,
        /// Its worker is given the language identification model.
        langid: bool,
    },
    Ready {
        model: &'static str,
        /// `None` while a transcription has it.
        worker: Option<Box<Counted>>,
        /// As the worker said, kept up to date with what its runs say of
        /// language identification.
        loaded: Loaded,
        /// Its worker was given the language identification model (at
        /// start, or as a run carrying it took the worker), and may hold
        /// it.
        langid: bool,
    },
    Failed(String),
}

struct Inner {
    settings: DictationSettings,
    engine: Engine,
    /// Bumped by each load, unload and crash: a load or a transcription
    /// that finds another one when it ends lost its worker meanwhile, and
    /// a transcription waiting for a load knows whether the failure it
    /// finds is that load's.
    generation: u64,
    last_use: Instant,
    devices: Vec<EngineDevice>,
    download: Option<DownloadStatus>,
    /// Transcriptions waiting for the worker.
    waiting: usize,
    /// Models being deleted: neither loaded nor downloaded meanwhile.
    deleting: Vec<&'static str>,
    /// Why the model runs on the CPU instead of the GPU asked for, after
    /// the GPU failed a run.
    cpu_fallback: Option<String>,
    /// The worker of the transcription under way, for the server stopping
    /// mid-run: set when a transcription takes the worker, cleared (under
    /// this lock) when its run returns, whatever the engine became
    /// meanwhile (an unload or a change leaves the run going). There is one
    /// at most: a worker is taken only from a ready engine, and a new
    /// worker starts only once the last one is gone (its [`Counted`] is
    /// dropped after the run cleared this).
    running: Option<Killer>,
    /// The worker of the transcription under way was given the language
    /// identification model (at start, or with that run), and may hold it
    /// until it ends: set and cleared with [`Self::running`], so a delete
    /// is refused even after an unload or a change left that run going.
    running_langid: bool,
    /// A transcription the GPU lost is loading the model again on the CPU:
    /// it takes the worker before anyone who waited meanwhile. Cleared when
    /// its wait for the worker ends, however it ends.
    retrying: bool,
    /// The worker listing the devices, for the server stopping meanwhile:
    /// set as it starts, cleared by that listing when it ends unless a
    /// later listing's took its place.
    listing: Option<Killer>,
    /// Who asked for the devices while the model loaded: if that load
    /// doesn't end loaded (its worker lists them), a worker of their own
    /// lists them (never downloading the engine), and each is told why
    /// that failed.
    relist: Vec<Asked>,
}

/// Told why the listing of the devices asked for, put off until a load
/// ended, failed.
type Asked = Box<dyn FnOnce(String) + Send>;

/// The downloads: the one under way, those waiting, and who waits for
/// each.
#[derive(Default)]
struct Queue {
    running: Option<Target>,
    pending: VecDeque<Target>,
    waiters: Vec<(Target, Done)>,
    /// Raised to stop the one under way; lowered as the next one starts.
    cancel: Arc<AtomicBool>,
    /// Whether the download thread runs.
    thread: bool,
}

impl Queue {
    /// Those waiting for `target`, taken out.
    fn take_waiters(&mut self, target: impl Fn(Target) -> bool) -> Vec<Done> {
        let (taken, kept) = std::mem::take(&mut self.waiters)
            .into_iter()
            .partition(|(waited, _)| target(*waited));
        self.waiters = kept;
        taken.into_iter().map(|(_, done)| done).collect()
    }

    /// `target` taken out of those queued, with who waited for it.
    fn drop_pending(&mut self, target: Target) -> Vec<Done> {
        if !self.pending.contains(&target) {
            return Vec::new();
        }
        self.pending.retain(|pending| *pending != target);
        self.take_waiters(|waited| waited == target)
    }
}

/// What loading the chosen model takes.
struct Plan {
    model: &'static Model,
    path: PathBuf,
    native: PathBuf,
    /// Where the language identification model is kept (or will be), for
    /// a model a hint changes.
    langid: Option<PathBuf>,
    device: Device,
    /// It goes on the CPU because the GPU failed a run.
    on_cpu_instead: bool,
}

/// A delete [`Dictation::begin_delete`] began, for
/// [`Dictation::finish_delete`] (or [`Dictation::abandon_delete`]): the
/// model, and the preferred languages deleting the identification model
/// cleared, put back if its file stays.
#[derive(Clone)]
pub struct Deletion {
    model: &'static Model,
    preferred: Vec<String>,
}

/// A worker taken for one transcription, with how to run it.
struct Taken {
    worker: Box<Counted>,
    generation: u64,
    language: Option<String>,
    /// What to choose among when `language` is `None`.
    preferred: Vec<String>,
    /// The language identification model, sent with preferred languages.
    langid: Option<PathBuf>,
    style: Style,
}

pub struct Dictation {
    state: PathBuf,
    parts: Parts,
    inner: Mutex<Inner>,
    /// A load ended, a worker came back, or the engine was unloaded.
    changed: Condvar,
    queue: Mutex<Queue>,
    /// A download ended.
    queue_changed: Condvar,
    alive: Arc<Alive>,
    listener: OnceLock<Listener>,
    stopping: AtomicBool,
    /// How many times the idle watcher has looked.
    idle_checks: AtomicU64,
    /// Once set, the next listing waits here, after its place was freed
    /// and before it clears what it kept, until the test sends (or drops
    /// the sender).
    #[cfg(test)]
    listing_pause: Mutex<Option<mpsc::Receiver<()>>>,
}

impl Dictation {
    /// The dictation of the server whose state folder is `state`, with its
    /// idle watcher running.
    pub fn new(state: PathBuf, parts: Parts) -> Arc<Self> {
        let settings = super::load(&state).unwrap_or_else(|error| {
            eprintln!("dictation: {error}; the defaults stand until it can be read");
            DictationSettings::default()
        });
        let grace = parts.stuck_grace;
        let dictation = Arc::new(Self {
            state,
            parts,
            inner: Mutex::new(Inner {
                settings,
                engine: Engine::Unloaded,
                generation: 0,
                last_use: Instant::now(),
                devices: Vec::new(),
                download: None,
                waiting: 0,
                deleting: Vec::new(),
                cpu_fallback: None,
                running: None,
                running_langid: false,
                retrying: false,
                listing: None,
                relist: Vec::new(),
            }),
            changed: Condvar::new(),
            queue: Mutex::default(),
            queue_changed: Condvar::new(),
            alive: Arc::new(Alive::new(grace)),
            listener: OnceLock::new(),
            stopping: AtomicBool::new(false),
            idle_checks: AtomicU64::new(0),
            #[cfg(test)]
            listing_pause: Mutex::new(None),
        });
        let reaped = Arc::downgrade(&dictation);
        let _ = dictation.alive.unstuck.set(Box::new(move |pid| {
            if let Some(dictation) = reaped.upgrade() {
                dictation.stuck_reaped(pid);
            }
        }));
        let watched = Arc::downgrade(&dictation);
        let check = dictation.parts.check;
        if let Err(error) = std::thread::Builder::new()
            .name("dictation-idle".into())
            .spawn(move || watch(&watched, check))
        {
            eprintln!("dictation: idle models won't be unloaded: {error}");
        }
        dictation
    }

    /// Tell `listener` every change of state, from then on.
    pub fn listen(&self, listener: impl Fn(&DictationStatus) + Send + Sync + 'static) {
        let _ = self.listener.set(Box::new(listener));
    }

    /// How it stands. While the last worker is stuck after its kill and no
    /// model is loaded or loading, the engine is failed because of it
    /// (whatever failed before), until it is reaped.
    pub fn status(&self) -> DictationStatus {
        let installed = fetch::installed_models(&self.state)
            .iter()
            .map(|model| model.id.to_string())
            .collect();
        let langid = fetch::is_installed(&self.state, &catalog::LANGID);
        let inner = self.lock();
        let stuck = self.alive.stuck();
        let (mut state, loaded) = match &inner.engine {
            Engine::Unloaded => (EngineState::Unloaded, None),
            Engine::Loading { .. } => (EngineState::Loading, None),
            Engine::Ready { loaded, .. } => (
                EngineState::Loaded,
                Some(LoadedStatus {
                    backend: loaded.backend.clone(),
                    device: loaded.device.clone(),
                    fallback: loaded.fallback.clone(),
                }),
            ),
            Engine::Failed(reason) => (EngineState::Failed(reason.clone()), None),
        };
        if let Some(pid) = stuck
            && matches!(inner.engine, Engine::Unloaded | Engine::Failed(_))
        {
            state = EngineState::Failed(stuck_reason(pid));
        }
        let langid_failed = match &inner.engine {
            Engine::Ready { loaded, .. } => langid_error(loaded).map(String::from),
            _ => None,
        };
        let capabilities = match &inner.engine {
            Engine::Ready { model, loaded, .. } => Some(abilities(
                model,
                &loaded.languages,
                langid,
                langid_failed.is_some(),
            )),
            _ => None,
        };
        DictationStatus {
            settings: inner.settings.clone(),
            state,
            installed,
            download: inner.download.clone(),
            loaded,
            devices: inner
                .devices
                .iter()
                .map(|device| DeviceStatus {
                    id: device.id.clone(),
                    name: device.name.clone(),
                    description: device.description.clone(),
                    kind: device.kind.clone(),
                    device_type: device.device_type.as_str().into(),
                    memory_total: device.memory_total,
                })
                .collect(),
            capabilities,
            langid: Some(LangidStatus {
                id: catalog::LANGID.id.into(),
                installed: langid,
                bytes: catalog::LANGID.bytes,
                error: langid_failed,
            }),
        }
    }

    /// Apply a client's `change` to the settings kept, under the lock, and
    /// keep the result. An invalid change, or settings kept that can't be
    /// read, keeps nothing and says why. A change of what the model was
    /// loaded with (engine, model, device) unloads it. Settings that prefer
    /// languages fetch the language identification model when missing.
    pub fn change(self: &Arc<Self>, change: &Value) -> Result<(), String> {
        let unloaded = {
            let mut inner = self.lock();
            self.change_kept(&mut inner, change)?
        };
        drop(unloaded);
        self.want_langid();
        self.announce();
        Ok(())
    }

    /// [`Self::change`]'s change of the settings, under the lock held as
    /// `inner`: the worker it unloads comes back, to be dropped (killed)
    /// out of the lock.
    fn change_kept(
        &self,
        inner: &mut Inner,
        change: &Value,
    ) -> Result<Option<Box<Counted>>, String> {
        let current = super::load(&self.state)?;
        let next = DictationSettings::merged(&current, change)?;
        super::save(&self.state, &next).map_err(|error| format!("{error:#}"))?;
        let reload = next.engine != inner.settings.engine
            || next.model != inner.settings.model
            || next.device != inner.settings.device;
        inner.settings = next;
        Ok(reload
            .then(|| {
                inner.cpu_fallback = None;
                self.reset(inner, false)
            })
            .flatten())
    }

    /// Fetch the language identification model in the background when the
    /// settings prefer languages for a model a hint changes (the only ones
    /// it is used for) and it isn't here (or queued, or being deleted)
    /// yet; why it failed is logged, and the status keeps saying it can't
    /// be used.
    fn want_langid(self: &Arc<Self>) {
        let wanted = {
            let inner = self.lock();
            uses_langid(&inner.settings) && !langid_being_deleted(&inner)
        };
        let target = Target::Model(&catalog::LANGID);
        if !wanted || self.present(target) {
            return;
        }
        self.fetch(
            target,
            Box::new(|ended| {
                if let Err(reason) = ended {
                    eprintln!("dictation: no language identification: {reason}");
                }
            }),
        );
    }

    /// Start loading the model in the background, unless it is loaded or
    /// loading; returns at once. Why it can't be loaded (no model chosen
    /// or downloaded, an engine that isn't there, the server stopping) is
    /// the error.
    pub fn preload(self: &Arc<Self>) -> Result<(), String> {
        let mut inner = self.lock();
        inner.last_use = Instant::now();
        match inner.engine {
            Engine::Unloaded | Engine::Failed(_) => self.start_load(&mut inner),
            Engine::Loading { .. } | Engine::Ready { .. } => Ok(()),
        }
    }

    /// Unload the model now: a worker still loading is killed at once, one
    /// transcribing when its run ends. The next load tries the GPU again.
    pub fn unload(&self) {
        let unloaded = {
            let mut inner = self.lock();
            inner.cpu_fallback = None;
            self.reset(&mut inner, false)
        };
        drop(unloaded);
        self.announce();
    }

    /// The text spoken in `pcm` (16 kHz mono), in `language`, else the
    /// setting's, else the one the model detects; loading the model first
    /// when it isn't, and waiting for a load or a transcription under way.
    #[cfg(test)]
    pub fn transcribe(
        self: &Arc<Self>,
        pcm: &[f32],
        language: Option<&str>,
    ) -> Result<DictationText, String> {
        self.transcribe_for(pcm, language, &|| false, None)
    }

    /// [`Self::transcribe`] for a client that may leave while it waits:
    /// `gone` says whether it has, and one that has is dropped when its
    /// turn comes. Given a time `by`, one still waiting for its turn then is
    /// told [`LATE`]; a run that started by then answers what it comes to.
    pub fn transcribe_for(
        self: &Arc<Self>,
        pcm: &[f32],
        language: Option<&str>,
        gone: &dyn Fn() -> bool,
        by: Option<Instant>,
    ) -> Result<DictationText, String> {
        if pcm.is_empty() {
            return Err("no audio to transcribe".into());
        }
        if pcm.len() > MAX_AUDIO_SAMPLES {
            return Err(format!(
                "audio must be at most {} minutes ({MAX_AUDIO_SAMPLES} samples at 16 kHz)",
                MAX_AUDIO_SAMPLES / SAMPLE_RATE / 60
            ));
        }
        let audio = Duration::from_secs_f64(pcm.len() as f64 / SAMPLE_RATE as f64);
        let mut fell_back = false;
        loop {
            let Taken {
                mut worker,
                generation,
                language,
                preferred,
                langid,
                style,
            } = self.acquire(language, gone, fell_back, by)?;
            let ran = worker.transcribe(
                pcm,
                language.as_deref(),
                &preferred,
                langid.as_deref(),
                style,
                self.parts.run_base + audio * 3,
            );
            let news = ran
                .as_ref()
                .ok()
                .and_then(|transcript| transcript.langid.clone());
            let backend = ran
                .as_ref()
                .err()
                .and_then(|error| error.downcast_ref::<BackendFailure>())
                .map(|failed| failed.0.clone());
            let (stale, told, again) = {
                let mut inner = self.lock();
                inner.running = None;
                inner.running_langid = false;
                inner.last_use = Instant::now();
                let ours = inner.generation == generation
                    && matches!(inner.engine, Engine::Ready { worker: None, .. });
                let outcome = if !ours {
                    (Some(worker), false, false)
                } else if let Some(why) = backend.filter(|_| !fell_back && on_gpu(&inner)) {
                    let reason = format!(
                        "the GPU failed a transcription ({why}); dictation runs on the CPU"
                    );
                    eprintln!("dictation: {reason}");
                    inner.cpu_fallback = Some(reason);
                    inner.generation += 1;
                    inner.engine = Engine::Unloaded;
                    // This run goes first on the CPU: whoever waits leaves
                    // the worker to it.
                    inner.retrying = true;
                    (Some(worker), true, true)
                } else if worker.stopped() {
                    let reason = match &ran {
                        Err(error) => format!("{error:#}"),
                        Ok(_) => "the dictation worker stopped".into(),
                    };
                    // Who waits for the worker starts a new one: this
                    // crash is this transcription's alone.
                    inner.generation += 1;
                    inner.engine = Engine::Failed(reason);
                    (Some(worker), true, false)
                } else {
                    let mut told = false;
                    if let Engine::Ready {
                        worker: slot,
                        loaded,
                        ..
                    } = &mut inner.engine
                    {
                        *slot = Some(worker);
                        // What the status says of identification changes.
                        if let Some(news) = news {
                            if let LangidNews::Ready(ms) = news {
                                eprintln!("dictation: language identification loaded in {ms} ms");
                            }
                            loaded.langid = Some(news);
                            told = true;
                        }
                    }
                    (None, told, false)
                };
                self.changed.notify_all();
                outcome
            };
            drop(stale);
            if told {
                self.announce();
            }
            if again {
                fell_back = true;
                continue;
            }
            let transcript = ran.map_err(|error| format!("{error:#}"))?;
            return Ok(DictationText {
                id: None,
                text: transcript.text,
                ms: transcript.ms,
                audio_ms: u64::try_from(audio.as_millis()).unwrap_or(u64::MAX),
                language: transcript.language,
            });
        }
    }

    /// [`Self::list_devices_for`] for whom nothing is told later.
    #[cfg(test)]
    pub fn list_devices(self: &Arc<Self>) -> Result<(), String> {
        self.list_devices_for(|_| {})
    }

    /// List the devices again with a worker of their own (the engine
    /// downloaded first if missing), counted as the one worker alive; a
    /// loaded or loading worker's list stands (the status has it once the
    /// model loads). A load that fails is followed by a listing of its own,
    /// which never downloads the engine: why that one fails is told to
    /// `asked` alone (and logged). While another worker holds the
    /// place (a run an unload left going, another listing, a worker being
    /// killed or stuck), it says which.
    pub fn list_devices_for(
        self: &Arc<Self>,
        asked: impl FnOnce(String) + Send + 'static,
    ) -> Result<(), String> {
        self.list(&mut Some(Box::new(asked)), true)
    }

    /// List the devices, downloading the engine first when missing only
    /// with `download` (else refused, saying so). Put off until a load
    /// under way ends, `asked` is taken, to be told why the listing after
    /// it failed.
    fn list(self: &Arc<Self>, asked: &mut Option<Asked>, download: bool) -> Result<(), String> {
        if self.stopping.load(Ordering::SeqCst) {
            return Err(STOPPING.into());
        }
        {
            let mut inner = self.lock();
            if engine_will_list(&mut inner, asked) {
                return Ok(());
            }
            if inner.settings.engine == EngineKind::GentleVoice {
                return Err(NOT_YET.into());
            }
        }
        let bundle = native_bundle(self.parts.native)?;
        if download {
            self.ensure(Target::Native)?;
        } else if !self.present(Target::Native) {
            return Err(NO_ENGINE.into());
        }
        if let Err(held) = self.alive.try_claim(&self.stopping) {
            if let Some(reason) = held_reason(held) {
                return Err(reason);
            }
            let mut inner = self.lock();
            // A load may have started meanwhile: its worker lists them.
            return if engine_will_list(&mut inner, asked) {
                Ok(())
            } else if inner.running.is_some() {
                Err(STILL_RUNNING.into())
            } else if inner.listing.is_some() {
                Err(STILL_LISTING.into())
            } else {
                Err(STILL_ENDING.into())
            };
        }
        let (alive, marked) = (self.alive.clone(), self.alive.clone());
        let mut ours = None;
        let listed = match (self.parts.program)() {
            Ok(program) => worker::list_devices(
                program,
                &fetch::native_dir(&self.state, bundle),
                self.parts.load_timeout,
                |killer| {
                    ours = Some(killer.clone());
                    self.listing_started(killer);
                },
                move || alive.release(),
                move |pid| marked.mark_stuck(pid),
            ),
            Err(error) => {
                alive.release();
                Err(error)
            }
        };
        // Its place is free from here: a later listing may have started.
        #[cfg(test)]
        {
            let paused = self
                .listing_pause
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            if let Some(paused) = paused {
                let _ = paused.recv();
            }
        }
        let listed = {
            let mut inner = self.lock();
            let still_ours = inner
                .listing
                .as_ref()
                .zip(ours.as_ref())
                .is_some_and(|(kept, ours)| kept.same(ours));
            if still_ours {
                inner.listing = None;
            }
            if self.stopping.load(Ordering::SeqCst) {
                return Err(STOPPING.into());
            }
            listed.map(|devices| inner.devices = devices)
        };
        match listed {
            Ok(()) => {
                self.announce();
                Ok(())
            }
            Err(error) => {
                // A worker that didn't list in time and is stuck after its
                // kill: the status says so.
                if self.alive.stuck().is_some() {
                    self.announce();
                }
                Err(format!("{error:#}"))
            }
        }
    }

    /// The devices asked for by `asked` while a load ran, which didn't end
    /// loaded: listed by a worker of their own, never downloading the
    /// engine; why that failed is told to each (and logged), and how the
    /// engine stands is left as it is.
    fn relist(self: &Arc<Self>, asked: Vec<Asked>) {
        let mut asked: Option<Asked> = Some(Box::new(move |reason: String| {
            for told in asked {
                told(reason.clone());
            }
        }));
        let Err(reason) = self.list(&mut asked, false) else {
            return;
        };
        eprintln!("dictation: could not list the devices: {reason}");
        if let Some(asked) = asked.take() {
            asked(reason);
        }
    }

    /// [`Self::relist`] on a thread of its own, so the load that ended
    /// holds nothing meanwhile; if none can start, each is told why.
    fn relist_apart(self: &Arc<Self>, asked: Vec<Asked>) {
        let asked = Arc::new(Mutex::new(Some(asked)));
        let (dictation, taken) = (self.clone(), asked.clone());
        let spawned = std::thread::Builder::new()
            .name("dictation-relist".into())
            .spawn(move || {
                let asked = taken.lock().unwrap_or_else(PoisonError::into_inner).take();
                if let Some(asked) = asked {
                    dictation.relist(asked);
                }
            });
        if let Err(error) = spawned {
            let reason = format!("could not list the devices: {error}");
            eprintln!("dictation: {reason}");
            let asked = asked.lock().unwrap_or_else(PoisonError::into_inner).take();
            for told in asked.into_iter().flatten() {
                told(reason.clone());
            }
        }
    }

    /// The stuck worker, process `pid`, has been reaped: a failure that
    /// blamed it no longer stands, and how it stands now is told.
    fn stuck_reaped(&self, pid: u32) {
        {
            let mut inner = self.lock();
            let stale = matches!(&inner.engine,
                Engine::Failed(reason) if reason.contains(&stuck_reason(pid)));
            if stale {
                inner.engine = Engine::Unloaded;
                self.changed.notify_all();
            }
        }
        self.announce();
    }

    /// The worker listing the devices runs: the server stopping kills it,
    /// and one that started as it stopped is killed at once.
    fn listing_started(&self, killer: Killer) {
        let mut inner = self.lock();
        if self.stopping.load(Ordering::SeqCst) {
            killer.kill();
        }
        inner.listing = Some(killer);
    }

    /// Download the catalog model `id`, and the engine with it when
    /// missing; `report` is told how the model's download ended, and why
    /// the engine's failed (which the status says too, while no model is
    /// loaded).
    pub fn download(
        self: &Arc<Self>,
        id: &str,
        report: impl Fn(Result<(), String>) + Send + Sync + 'static,
    ) -> Result<(), String> {
        let model = catalog::model(id).ok_or_else(|| format!("{id} is not a dictation model"))?;
        if self.lock().deleting.contains(&model.id) {
            return Err(format!("{} is being deleted", model.label));
        }
        let report = Arc::new(report);
        let engine = report.clone();
        let dictation = Arc::downgrade(self);
        self.fetch(
            Target::Native,
            Box::new(move |ended| {
                let Err(reason) = ended else { return };
                eprintln!("dictation: {reason}");
                if reason == FetchError::Cancelled.to_string() {
                    return;
                }
                if let Some(dictation) = dictation.upgrade() {
                    dictation.engine_failed(&reason);
                }
                engine(Err(reason));
            }),
        );
        self.fetch(Target::Model(model), Box::new(move |ended| report(ended)));
        Ok(())
    }

    /// Delete the downloaded model `id`: refused while it is loaded or
    /// loading; its download, queued or under way, is stopped first, and
    /// meanwhile it can neither be loaded nor downloaded again.
    #[cfg(test)]
    pub fn delete(self: &Arc<Self>, id: &str) -> Result<(), String> {
        let deletion = self.begin_delete(id)?;
        self.finish_delete(deletion)
    }

    /// A client left: whoever waits for the worker checks at once whether
    /// it was theirs. The server calls it with no lock of its own held.
    pub fn client_left(&self) {
        let _inner = self.lock();
        self.changed.notify_all();
    }

    /// The first half of [`Self::delete`], at once: refused while the model
    /// is loaded or loading, or being deleted already; else it is marked as
    /// being deleted (neither loaded nor downloaded from then on) until
    /// [`Self::finish_delete`] (which may run on another thread) ends.
    ///
    /// The language identification model ([`catalog::LANGID`]) is deleted
    /// by its id too: refused while a loaded or loading worker, or the one
    /// of a run under way, was given it (it may hold the file); the
    /// preferred languages, which would fetch it again, are cleared with
    /// it, and put back if its file stays (see [`Self::finish_delete`]).
    pub fn begin_delete(&self, id: &str) -> Result<Deletion, String> {
        let model =
            catalog::kept_model(id).ok_or_else(|| format!("{id} is not a dictation model"))?;
        let langid = model.id == catalog::LANGID.id;
        let (unloaded, preferred) = {
            let mut inner = self.lock();
            match &inner.engine {
                Engine::Ready { model: loaded, .. } if *loaded == model.id => {
                    return Err(format!("{} is loaded; unload it first", model.label));
                }
                Engine::Loading { model: loading, .. } if *loading == model.id => {
                    return Err(format!("{} is loading; unload it first", model.label));
                }
                Engine::Ready { langid: true, .. } | Engine::Loading { langid: true, .. }
                    if langid =>
                {
                    return Err(LANGID_IN_USE.into());
                }
                _ => {}
            }
            // A run an unload or a change left going may hold it too.
            if langid && inner.running_langid {
                return Err(LANGID_IN_USE.into());
            }
            if inner.deleting.contains(&model.id) {
                return Err(format!("{} is being deleted", model.label));
            }
            let preferred = if langid {
                inner.settings.preferred_languages.clone()
            } else {
                Vec::new()
            };
            let unloaded = if preferred.is_empty() {
                None
            } else {
                self.change_kept(&mut inner, &serde_json::json!({"preferredLanguages": []}))?
            };
            inner.deleting.push(model.id);
            (unloaded, preferred)
        };
        // Clearing them never unloads the model.
        drop(unloaded);
        Ok(Deletion { model, preferred })
    }

    /// The second half of [`Self::delete`]: stop the model's download,
    /// remove its file, and unmark it. A file that couldn't be removed
    /// puts back the preferred languages the delete cleared (unless others
    /// were chosen meanwhile), and the error says why. Unmarked, the
    /// identification model is fetched again if preferred languages ask
    /// for it (set again during the delete, or put back).
    pub fn finish_delete(self: &Arc<Self>, deletion: Deletion) -> Result<(), String> {
        let deleted = self.delete_file(deletion.model).map_err(|why| {
            match self.put_back_preferred(&deletion.preferred) {
                Ok(()) => why,
                Err(lost) => format!("{why}; the preferred languages were not put back: {lost}"),
            }
        });
        self.unmark_deleting(deletion.model);
        self.want_langid();
        self.announce();
        deleted
    }

    /// A delete [`Self::begin_delete`] marked that won't go on (its thread
    /// couldn't start): the model is unmarked, its file left alone, the
    /// preferred languages it cleared put back, and the identification
    /// model fetched if they ask for it and it isn't here.
    pub fn abandon_delete(self: &Arc<Self>, deletion: Deletion) {
        if let Err(lost) = self.put_back_preferred(&deletion.preferred) {
            eprintln!("dictation: the preferred languages were not put back: {lost}");
        }
        self.unmark_deleting(deletion.model);
        self.want_langid();
        self.announce();
    }

    /// The preferred languages a delete of the identification model
    /// cleared, kept again while none were chosen since.
    fn put_back_preferred(&self, preferred: &[String]) -> Result<(), String> {
        if preferred.is_empty() {
            return Ok(());
        }
        let unloaded = {
            let mut inner = self.lock();
            if !inner.settings.preferred_languages.is_empty() {
                return Ok(());
            }
            self.change_kept(
                &mut inner,
                &serde_json::json!({"preferredLanguages": preferred}),
            )?
        };
        // Preferred languages never unload the model.
        drop(unloaded);
        Ok(())
    }

    fn unmark_deleting(&self, model: &'static Model) {
        self.lock()
            .deleting
            .retain(|deleting| *deleting != model.id);
    }

    /// Stop `model`'s download and remove its file.
    fn delete_file(&self, model: &'static Model) -> Result<(), String> {
        let target = Target::Model(model);
        let mut queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        let mut dropped = queue.drop_pending(target);
        if queue.running == Some(target) {
            queue.cancel.store(true, Ordering::SeqCst);
            while queue.running == Some(target) {
                queue = self
                    .queue_changed
                    .wait(queue)
                    .unwrap_or_else(PoisonError::into_inner);
            }
        }
        // Queued again while it was waiting: dropped too.
        dropped.extend(queue.drop_pending(target));
        // Under the queue's lock: no download of it starts meanwhile.
        let deleted = fetch::delete_model(&self.state, model.id);
        drop(queue);
        for done in dropped {
            done(Err(
                "the download was cancelled: the model was deleted".into()
            ));
        }
        deleted.map(drop)
    }

    /// Stop the download under way and drop those waiting.
    pub fn cancel(&self) {
        let dropped = {
            let mut queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
            queue.cancel.store(true, Ordering::SeqCst);
            let pending = std::mem::take(&mut queue.pending);
            queue.take_waiters(|waited| pending.contains(&waited))
        };
        for done in dropped {
            done(Err(FetchError::Cancelled.to_string()));
        }
    }

    /// The server stops: downloads stop, the worker is killed (even one
    /// loading, transcribing or listing the devices), anyone waiting is
    /// told, and nothing loads from then on.
    pub fn shutdown(&self) {
        self.stopping.store(true, Ordering::SeqCst);
        self.cancel();
        let unloaded = {
            let mut inner = self.lock();
            if let Some(listing) = &inner.listing {
                listing.kill();
            }
            self.reset(&mut inner, true)
        };
        drop(unloaded);
        self.alive.wake();
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Tell the listener how it stands now.
    fn announce(&self) {
        if let Some(listener) = self.listener.get() {
            listener(&self.status());
        }
    }

    /// The engine's download failed for `reason`: said in the status while
    /// no model is loaded or loading.
    fn engine_failed(&self, reason: &str) {
        {
            let mut inner = self.lock();
            let idle = matches!(inner.engine, Engine::Unloaded | Engine::Failed(_));
            if !idle || self.stopping.load(Ordering::SeqCst) {
                return;
            }
            inner.engine = Engine::Failed(reason.into());
        }
        self.announce();
    }

    /// Unload: the engine is unloaded at once, a worker still loading is
    /// killed, and a load or transcription under way finds a new generation
    /// when it ends and drops its worker; with `kill_running`, the worker
    /// transcribing is killed too, even one an earlier unload left running.
    /// An idle worker comes back, to be dropped (killed) out of the lock.
    fn reset(&self, inner: &mut Inner, kill_running: bool) -> Option<Box<Counted>> {
        inner.generation += 1;
        if kill_running && let Some(running) = &inner.running {
            running.kill();
        }
        let worker = match std::mem::replace(&mut inner.engine, Engine::Unloaded) {
            Engine::Loading {
                killer: Some(killer),
                ..
            } => {
                killer.kill();
                None
            }
            Engine::Ready {
                worker: Some(worker),
                ..
            } => Some(worker),
            Engine::Ready { worker: None, .. }
            | Engine::Loading { killer: None, .. }
            | Engine::Unloaded
            | Engine::Failed(_) => None,
        };
        self.changed.notify_all();
        worker
    }

    /// What loading the model the settings choose takes, or why it can't
    /// be.
    fn plan(&self, inner: &Inner) -> Result<Plan, String> {
        let settings = &inner.settings;
        if settings.engine == EngineKind::GentleVoice {
            return Err(NOT_YET.into());
        }
        let id = settings
            .model
            .as_deref()
            .ok_or("choose a dictation model first")?;
        let model = catalog::model(id)
            .ok_or_else(|| format!("{id} is not a dictation model; choose one from the catalog"))?;
        if inner.deleting.contains(&model.id) {
            return Err(format!("{} is being deleted", model.label));
        }
        if !fetch::is_installed(&self.state, model) {
            return Err(format!(
                "the model {} ({id}) is not downloaded; download it first",
                model.label
            ));
        }
        let bundle = native_bundle(self.parts.native)?;
        let on_cpu_instead =
            inner.cpu_fallback.is_some() && !matches!(settings.device, Device::Cpu(_));
        Ok(Plan {
            model,
            path: fetch::model_path(&self.state, model),
            native: fetch::native_dir(&self.state, bundle),
            // Loaded with the model only while it would be used.
            langid: (uses_langid(settings) && self.langid_handed(inner))
                .then(|| fetch::model_path(&self.state, &catalog::LANGID)),
            device: if on_cpu_instead {
                Device::Cpu(None)
            } else {
                settings.device.clone()
            },
            on_cpu_instead,
        })
    }

    /// Whether a run or a worker starting now may be handed the language
    /// identification model: it is here, whole, and not being deleted.
    /// Else it detects as with none preferred, and isn't marked as given
    /// it (a missing file would fail identification for its life).
    fn langid_handed(&self, inner: &Inner) -> bool {
        !langid_being_deleted(inner) && fetch::is_installed(&self.state, &catalog::LANGID)
    }

    /// Mark the engine loading and load it on a thread of its own.
    fn start_load(self: &Arc<Self>, inner: &mut Inner) -> Result<(), String> {
        if self.stopping.load(Ordering::SeqCst) {
            return Err(STOPPING.into());
        }
        let plan = self.plan(inner)?;
        inner.generation += 1;
        let generation = inner.generation;
        inner.engine = Engine::Loading {
            model: plan.model.id,
            killer: None,
            langid: plan.langid.is_some(),
        };
        let dictation = self.clone();
        let spawned = std::thread::Builder::new()
            .name("dictation-load".into())
            .spawn(move || dictation.load(generation, plan));
        if let Err(error) = spawned {
            let reason = format!("could not load the model: {error}");
            inner.engine = Engine::Failed(reason.clone());
            return Err(reason);
        }
        Ok(())
    }

    /// Load `plan` as load `generation`: the engine first, when missing,
    /// then a worker with the model. A load overtaken by an unload drops
    /// its worker.
    fn load(self: Arc<Self>, generation: u64, plan: Plan) {
        self.announce();
        let started = self.ensure(Target::Native).and_then(|()| {
            // Queued after the engine, and not waited for: the worker uses
            // it once it is here.
            self.want_langid();
            self.start_worker(generation, &plan)
        });
        let (stale, relist) = {
            let mut inner = self.lock();
            let stale = if inner.generation != generation {
                started.ok()
            } else {
                match started {
                    Ok(worker) => {
                        let mut loaded = worker.loaded().clone();
                        if plan.on_cpu_instead && loaded.fallback.is_none() {
                            loaded.fallback = inner.cpu_fallback.clone();
                        }
                        eprintln!(
                            "dictation: {} loaded on {} ({}) in {} ms, warm-up {} ms{}{}",
                            plan.model.id,
                            loaded.device,
                            loaded.backend,
                            loaded.ms,
                            loaded.warmup_ms,
                            loaded
                                .fallback
                                .as_ref()
                                .map(|why| format!(", on the CPU: {why}"))
                                .unwrap_or_default(),
                            match &loaded.langid {
                                Some(LangidNews::Ready(ms)) => {
                                    format!(", language identification {ms} ms")
                                }
                                Some(LangidNews::Failed(why)) => format!(", {why}"),
                                None => String::new(),
                            }
                        );
                        inner.devices = worker.devices().to_vec();
                        inner.last_use = Instant::now();
                        inner.engine = Engine::Ready {
                            model: plan.model.id,
                            worker: Some(Box::new(worker)),
                            loaded,
                            langid: plan.langid.is_some(),
                        };
                    }
                    Err(reason) => {
                        eprintln!("dictation: {reason}");
                        inner.engine = Engine::Failed(reason);
                    }
                }
                self.changed.notify_all();
                None
            };
            // Devices asked for while it loaded: a model loaded has them
            // listed; else (it failed, or was unloaded) a worker of their
            // own lists them. A load under way now keeps the question.
            let relist = match inner.engine {
                Engine::Loading { .. } => Vec::new(),
                Engine::Ready { .. } => {
                    inner.relist.clear();
                    Vec::new()
                }
                Engine::Unloaded | Engine::Failed(_) => std::mem::take(&mut inner.relist),
            };
            (stale, relist)
        };
        // Gone first, so the listing finds its place free.
        drop(stale);
        self.announce();
        if !relist.is_empty() {
            self.relist_apart(relist);
        }
    }

    /// Start the worker for load `generation` once the last one is gone,
    /// letting an unload kill it while it loads, and wait for its model.
    fn start_worker(&self, generation: u64, plan: &Plan) -> Result<Counted, String> {
        const OVERTAKEN: &str = "the load was overtaken";
        if let Err(held) = self.alive.claim(&self.stopping) {
            return Err(held_reason(held).unwrap_or_else(|| STOPPING.into()));
        }
        if self.lock().generation != generation {
            self.alive.release();
            return Err(OVERTAKEN.into());
        }
        let launched = (self.parts.program)().and_then(|program| {
            WorkerProcess::launch_model(
                program,
                &plan.native,
                &plan.path,
                &plan.device,
                plan.langid.as_deref(),
            )
        });
        let process = match launched {
            Ok(process) => process,
            Err(error) => {
                self.alive.release();
                return Err(format!("{error:#}"));
            }
        };
        let mut worker = Counted {
            process,
            alive: self.alive.clone(),
        };
        let overtaken = {
            let mut inner = self.lock();
            if inner.generation != generation || self.stopping.load(Ordering::SeqCst) {
                true
            } else {
                if let Engine::Loading { killer, .. } = &mut inner.engine {
                    *killer = Some(worker.killer());
                }
                false
            }
        };
        if overtaken {
            return Err(OVERTAKEN.into());
        }
        worker
            .wait_loaded(self.parts.load_timeout)
            .map_err(|error| format!("{error:#}"))?;
        Ok(worker)
    }

    /// Take the worker for one transcription, with the language and style
    /// it runs in: waiting for a load or another transcription (with at
    /// most [`MAX_WAITING`] others), and starting a load when the model
    /// isn't loaded. A load waited for that fails is the answer; a failure
    /// found before is retried. The `retry` of a run the GPU lost is never
    /// told dictation is busy, nor that it took too long (it started in
    /// time), and takes the worker first.
    fn acquire(
        self: &Arc<Self>,
        language: Option<&str>,
        gone: &dyn Fn() -> bool,
        retry: bool,
        by: Option<Instant>,
    ) -> Result<Taken, String> {
        let mut inner = self.lock();
        if !retry && inner.waiting >= MAX_WAITING {
            return Err(BUSY.into());
        }
        inner.waiting += 1;
        let by = by.filter(|_| !retry);
        let (mut inner, taken) = self.wait_for_worker(inner, language, gone, retry, by);
        inner.waiting -= 1;
        if retry {
            // Taken, or failed: whoever waits may take the worker again.
            inner.retrying = false;
            self.changed.notify_all();
        }
        taken
    }

    fn wait_for_worker<'a>(
        self: &'a Arc<Self>,
        mut inner: MutexGuard<'a, Inner>,
        language: Option<&str>,
        gone: &dyn Fn() -> bool,
        retry: bool,
        by: Option<Instant>,
    ) -> (MutexGuard<'a, Inner>, Result<Taken, String>) {
        enum Next {
            Take,
            Wait,
            Fail(String),
            Load,
        }
        let mut waited = None;
        loop {
            if self.stopping.load(Ordering::SeqCst) {
                return (inner, Err(STOPPING.into()));
            }
            // Under this lock: `gone` takes the server's (see the module's
            // Locks). One that panics counts as gone, so this place is
            // always freed.
            if std::panic::catch_unwind(AssertUnwindSafe(gone)).unwrap_or(true) {
                return (inner, Err(GONE.into()));
            }
            // A worker that died while idle is let go (it is dead: dropping
            // it only reaps it), and a new one loaded.
            let died = match &mut inner.engine {
                Engine::Ready {
                    worker: Some(worker),
                    ..
                } => worker.ended(),
                _ => None,
            };
            if let Some(how) = died {
                eprintln!("dictation: the worker had ended ({how}); starting a new one");
                inner.generation += 1;
                inner.engine = Engine::Unloaded;
            }
            let generation = inner.generation;
            // The run the GPU lost goes first.
            let held = inner.retrying && !retry;
            let next = match &inner.engine {
                Engine::Ready {
                    worker: Some(_), ..
                } if !held => Next::Take,
                Engine::Ready { .. } => Next::Wait,
                Engine::Loading { .. } => {
                    waited = Some(generation);
                    Next::Wait
                }
                Engine::Failed(reason) if waited == Some(generation) => Next::Fail(reason.clone()),
                Engine::Unloaded | Engine::Failed(_) => Next::Load,
            };
            match next {
                Next::Take => {
                    let Engine::Ready { worker, model, .. } = &mut inner.engine else {
                        unreachable!("the engine was ready");
                    };
                    let worker = worker.take().expect("the worker was there");
                    let hinted = catalog::model(model).is_some_and(|model| model.language_hint);
                    inner.running = Some(worker.killer());
                    inner.last_use = Instant::now();
                    let language = language
                        .map(String::from)
                        .or_else(|| inner.settings.language.clone());
                    // Only detection chooses among the preferred, and only
                    // for a model a hint changes; with them goes the model
                    // that chooses, for a worker started without it. While
                    // that model isn't here or is being deleted, the run
                    // detects as with none preferred.
                    let preferred = match language {
                        None if hinted && self.langid_handed(&inner) => {
                            inner.settings.preferred_languages.clone()
                        }
                        _ => Vec::new(),
                    };
                    let langid = (!preferred.is_empty())
                        .then(|| fetch::model_path(&self.state, &catalog::LANGID));
                    // Given from now on, under this lock: a delete during
                    // this run (the worker may be loading the file) is
                    // refused, and after it while the worker lives.
                    inner.running_langid = match &mut inner.engine {
                        Engine::Ready { langid: given, .. } => {
                            *given |= langid.is_some();
                            *given
                        }
                        _ => unreachable!("the engine was ready"),
                    };
                    let style = inner.settings.style;
                    return (
                        inner,
                        Ok(Taken {
                            worker,
                            generation,
                            language,
                            preferred,
                            langid,
                            style,
                        }),
                    );
                }
                Next::Fail(reason) => return (inner, Err(reason)),
                Next::Load => {
                    if let Err(reason) = self.start_load(&mut inner) {
                        return (inner, Err(reason));
                    }
                    waited = Some(inner.generation);
                    continue;
                }
                Next::Wait => {}
            }
            inner = match by {
                None => self
                    .changed
                    .wait(inner)
                    .unwrap_or_else(PoisonError::into_inner),
                Some(by) => {
                    let left = by.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return (inner, Err(LATE.into()));
                    }
                    self.changed
                        .wait_timeout(inner, left)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0
                }
            };
        }
    }

    /// Unload the model if it has been idle long enough; a worker found
    /// dead meanwhile fails the engine, saying how it ended.
    fn unload_if_idle(&self) {
        let (unloaded, died) = {
            let mut inner = self.lock();
            let died = match &mut inner.engine {
                Engine::Ready {
                    worker: Some(worker),
                    ..
                } => worker.ended(),
                _ => None,
            };
            if let Some(how) = died {
                inner.generation += 1;
                let reason = format!("the dictation worker stopped while idle ({how})");
                let dead = match std::mem::replace(&mut inner.engine, Engine::Failed(reason)) {
                    Engine::Ready { worker, .. } => worker,
                    _ => None,
                };
                self.changed.notify_all();
                (dead, true)
            } else {
                let idle = matches!(
                    inner.engine,
                    Engine::Ready {
                        worker: Some(_),
                        ..
                    }
                );
                let due = idle && self.due(inner.settings.unload_after, inner.last_use.elapsed());
                (due.then(|| self.reset(&mut inner, false)).flatten(), false)
            }
        };
        if died {
            drop(unloaded);
            eprintln!("dictation: the worker stopped while idle");
            self.announce();
        } else if let Some(worker) = unloaded {
            drop(worker);
            eprintln!("dictation: the model was idle; unloaded");
            self.announce();
        }
    }

    /// Whether a model idle for `idle` is due to unload, a minute being
    /// [`Parts::minute`].
    fn due(&self, after: UnloadAfter, idle: Duration) -> bool {
        let scale = Duration::from_secs(60).as_secs_f64() / self.parts.minute.as_secs_f64();
        after.due(idle.mul_f64(scale))
    }

    /// `target` downloaded, waiting for it.
    fn ensure(self: &Arc<Self>, target: Target) -> Result<(), String> {
        let (sender, receiver) = mpsc::channel();
        self.fetch(
            target,
            Box::new(move |ended| {
                let _ = sender.send(ended);
            }),
        );
        receiver
            .recv()
            .unwrap_or_else(|_| Err("the download stopped".into()))
    }

    /// Whether `target` is here already.
    fn present(&self, target: Target) -> bool {
        match target {
            Target::Native => self
                .parts
                .native
                .is_some_and(|bundle| fetch::native_ready(&self.state, bundle)),
            Target::Model(model) => fetch::is_installed(&self.state, model),
        }
    }

    /// Download `target`, telling `done`: joining its download when it is
    /// queued or under way, else queuing it. Nothing starts once the
    /// server stops.
    fn fetch(self: &Arc<Self>, target: Target, done: Done) {
        if self.present(target) {
            done(Ok(()));
            return;
        }
        if self.stopping.load(Ordering::SeqCst) {
            done(Err(STOPPING.into()));
            return;
        }
        let mut queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        let joined = queue.running == Some(target) || queue.pending.contains(&target);
        queue.waiters.push((target, done));
        if joined {
            return;
        }
        queue.pending.push_back(target);
        if queue.thread {
            return;
        }
        let dictation = self.clone();
        match std::thread::Builder::new()
            .name("dictation-download".into())
            .spawn(move || dictation.download_queued())
        {
            Ok(_) => queue.thread = true,
            Err(error) => {
                queue.pending.retain(|pending| *pending != target);
                let failed = queue.take_waiters(|waited| waited == target);
                drop(queue);
                for done in failed {
                    done(Err(format!("could not start the download: {error}")));
                }
            }
        }
    }

    /// The download thread: each target queued, in turn, until none is.
    fn download_queued(self: Arc<Self>) {
        loop {
            let (target, cancel) = {
                let mut queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
                match queue.pending.pop_front() {
                    None => {
                        queue.running = None;
                        queue.thread = false;
                        return;
                    }
                    Some(target) => {
                        queue.running = Some(target);
                        queue.cancel.store(false, Ordering::SeqCst);
                        (target, queue.cancel.clone())
                    }
                }
            };
            let ended = if self.present(target) {
                Ok(())
            } else {
                self.download_one(target, &cancel)
            };
            let waiting = {
                let mut queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
                queue.running = None;
                self.queue_changed.notify_all();
                queue.take_waiters(|waited| waited == target)
            };
            for done in waiting {
                done(ended.clone());
            }
        }
    }

    /// Download `target`, telling its progress.
    fn download_one(&self, target: Target, cancel: &AtomicBool) -> Result<(), String> {
        let progress = |done, total| DownloadStatus {
            target: target.name().into(),
            done,
            total,
        };
        self.lock().download = Some(progress(0, target.bytes()));
        self.announce();
        let mut told = Instant::now();
        let ended = (self.parts.fetch)(
            &self.state,
            target,
            &mut |done, total| {
                self.lock().download = Some(progress(done, total));
                if told.elapsed() >= PROGRESS_EVERY {
                    told = Instant::now();
                    self.announce();
                }
            },
            cancel,
        );
        self.lock().download = None;
        self.announce();
        ended.map_err(|error| match error {
            FetchError::Cancelled => error.to_string(),
            FetchError::Failed(why) => format!("could not download {}: {why}", target.label()),
        })
    }
}

/// Whether the engine's worker lists the devices (it is loaded or
/// loading), so listing them needs no worker of its own; a load is asked
/// to have them listed if it fails, and takes `asked`, to be told why that
/// failed.
fn engine_will_list(inner: &mut Inner, asked: &mut Option<Asked>) -> bool {
    match inner.engine {
        Engine::Loading { .. } => {
            inner.relist.extend(asked.take());
            true
        }
        Engine::Ready { .. } => true,
        Engine::Unloaded | Engine::Failed(_) => false,
    }
}

/// Whether the language identification model is being deleted: neither a
/// run nor a worker started meanwhile is handed it (they detect the
/// language as with none preferred), nor is it fetched.
fn langid_being_deleted(inner: &Inner) -> bool {
    inner.deleting.contains(&catalog::LANGID.id)
}

/// Whether `settings` would use the language identification model: the
/// transcribe.cpp engine, preferred languages, and a model a hint changes.
fn uses_langid(settings: &DictationSettings) -> bool {
    settings.engine == EngineKind::TranscribeCpp
        && !settings.preferred_languages.is_empty()
        && settings
            .model
            .as_deref()
            .and_then(catalog::model)
            .is_some_and(|model| model.language_hint)
}

/// Whether the model runs on a GPU, so a failure of the GPU's backend can
/// be met by loading it on the CPU: it is loaded, not on the CPU already
/// by the settings or after a fallback.
fn on_gpu(inner: &Inner) -> bool {
    inner.cpu_fallback.is_none()
        && !matches!(inner.settings.device, Device::Cpu(_))
        && matches!(&inner.engine, Engine::Ready { loaded, .. } if loaded.fallback.is_none())
}

/// Unload `dictation`'s model once idle long enough, checking every
/// `check`, until it is dropped or stops.
fn watch(dictation: &Weak<Dictation>, check: Duration) {
    loop {
        std::thread::sleep(check);
        let Some(dictation) = dictation.upgrade() else {
            return;
        };
        if dictation.stopping.load(Ordering::SeqCst) {
            return;
        }
        dictation.unload_if_idle();
        dictation.idle_checks.fetch_add(1, Ordering::SeqCst);
    }
}

#[cfg(test)]
pub(crate) mod tests;
