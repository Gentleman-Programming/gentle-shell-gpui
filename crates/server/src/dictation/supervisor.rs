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
//!   next one waits. Each gets 30 s plus three times the audio's length.
//! - **Unloading.** The worker is killed (so every byte the model held is
//!   freed) once it has been idle as long as `unloadAfter` says (checked
//!   every [`CHECK_EVERY`], never while loading or transcribing), when a
//!   setting it was loaded with changes (engine, model, device), or when a
//!   client asks. A worker that crashes leaves the engine failed, saying
//!   why; the next use starts a new one.
//! - **Downloads** run one at a time on a thread of their own; asking for a
//!   target already queued or under way joins it. Deleting a model waits
//!   for its download to stop (cancelled) first, so a download never brings
//!   back a model that was deleted, and is refused while it is loaded.
//!
//! Every change of state is told to [`Dictation::listen`]'s listener: the
//! server sends it to this machine's clients.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError, Weak, mpsc};
use std::time::{Duration, Instant};

use anyhow::Result;
use pi_rpc::remote::dictation::{
    CatalogEntry, Device, DeviceStatus, DictationSettings, DictationStatus, DictationText,
    DownloadStatus, Engine as EngineKind, EngineState, LoadedStatus, MAX_AUDIO_SAMPLES,
    SAMPLE_RATE, Style, UnloadAfter,
};
use serde_json::Value;

use super::catalog::{self, Model, NativeBundle};
use super::fetch::{self, FetchError, Progress};
use super::worker::{self, EngineDevice, Loaded, WorkerProcess};

/// What the Gentle Shell voice engine answers until it exists.
const NOT_YET: &str = "the gentle-voice engine is not available yet; choose transcribe-cpp";

/// How long a worker has to load its model and warm it up: a first GPU run
/// on a cold driver cache has taken 47 s in a debug build.
pub const LOAD_TIMEOUT: Duration = Duration::from_secs(300);

/// How often an idle model is checked for unloading.
pub const CHECK_EVERY: Duration = Duration::from_secs(15);

/// A transcription's time on top of three times its audio's length.
const RUN_BASE: Duration = Duration::from_secs(30);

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
            let bundle = native_bundle().map_err(FetchError::Failed)?;
            fetch::ensure_native(state, bundle, progress, cancel).map(drop)
        }
        Target::Model(model) => fetch::ensure_model(state, model, progress, cancel).map(drop),
    }
}

/// The engine built for this platform.
fn native_bundle() -> Result<&'static NativeBundle, String> {
    catalog::native_lane().ok_or_else(|| {
        format!(
            "transcribe.cpp has no engine for {} {}",
            std::env::consts::OS,
            std::env::consts::ARCH
        )
    })
}

/// The models offered, as `dictation_catalog` lists them.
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
        })
        .collect()
}

/// Whether the model is in memory.
enum Engine {
    Unloaded,
    Loading {
        model: &'static str,
    },
    Ready {
        model: &'static str,
        /// `None` while a transcription has it.
        worker: Option<Box<WorkerProcess>>,
        loaded: Loaded,
    },
    Failed(String),
}

impl Engine {
    /// The model it holds or is loading.
    fn model(&self) -> Option<&'static str> {
        match self {
            Self::Loading { model } | Self::Ready { model, .. } => Some(model),
            Self::Unloaded | Self::Failed(_) => None,
        }
    }
}

struct Inner {
    settings: DictationSettings,
    engine: Engine,
    /// Bumped by each load and unload: a load or a transcription that
    /// finds another one when it ends lost its worker meanwhile.
    generation: u64,
    last_use: Instant,
    devices: Vec<EngineDevice>,
    download: Option<DownloadStatus>,
}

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
}

/// What loading the chosen model takes.
struct Plan {
    model: &'static Model,
    path: PathBuf,
    native: PathBuf,
    device: Device,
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
    listener: OnceLock<Listener>,
    stopping: AtomicBool,
}

impl Dictation {
    /// The dictation of the server whose state folder is `state`, with its
    /// idle watcher running.
    pub fn new(state: PathBuf, parts: Parts) -> Arc<Self> {
        let settings = super::load(&state).unwrap_or_else(|error| {
            eprintln!("dictation: {error}; the defaults stand until it can be read");
            DictationSettings::default()
        });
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
            }),
            changed: Condvar::new(),
            queue: Mutex::default(),
            queue_changed: Condvar::new(),
            listener: OnceLock::new(),
            stopping: AtomicBool::new(false),
        });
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

    /// How it stands.
    pub fn status(&self) -> DictationStatus {
        let installed = fetch::installed_models(&self.state)
            .iter()
            .map(|model| model.id.to_string())
            .collect();
        let inner = self.lock();
        let (state, loaded) = match &inner.engine {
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
        }
    }

    /// Apply a client's `change` to the settings kept, under the lock, and
    /// keep the result. An invalid change, or settings kept that can't be
    /// read, keeps nothing and says why. A change of what the model was
    /// loaded with (engine, model, device) unloads it.
    pub fn change(&self, change: &Value) -> Result<(), String> {
        let unloaded = {
            let mut inner = self.lock();
            let current = super::load(&self.state)?;
            let next = DictationSettings::merged(&current, change)?;
            super::save(&self.state, &next).map_err(|error| format!("{error:#}"))?;
            let reload = next.engine != inner.settings.engine
                || next.model != inner.settings.model
                || next.device != inner.settings.device;
            inner.settings = next;
            reload.then(|| self.reset(&mut inner))
        };
        drop(unloaded);
        self.announce();
        Ok(())
    }

    /// Start loading the model in the background, unless it is loaded or
    /// loading; returns at once. Why it can't be loaded (no model chosen
    /// or downloaded, an engine that isn't there) is the error.
    pub fn preload(self: &Arc<Self>) -> Result<(), String> {
        let mut inner = self.lock();
        inner.last_use = Instant::now();
        match inner.engine {
            Engine::Unloaded | Engine::Failed(_) => self.start_load(&mut inner),
            Engine::Loading { .. } | Engine::Ready { .. } => Ok(()),
        }
    }

    /// Unload the model now (a transcription under way ends first).
    pub fn unload(&self) {
        let unloaded = self.reset(&mut self.lock());
        drop(unloaded);
        self.announce();
    }

    /// The text spoken in `pcm` (16 kHz mono), in `language`, else the
    /// setting's, else the one the model detects; loading the model first
    /// when it isn't, and waiting for a load or a transcription under way.
    pub fn transcribe(
        self: &Arc<Self>,
        pcm: &[f32],
        language: Option<&str>,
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
        let (mut worker, generation, language, style) = self.acquire(language)?;
        let ran = worker.transcribe(pcm, language.as_deref(), style, RUN_BASE + audio * 3);
        let (stale, failed) = {
            let mut inner = self.lock();
            inner.last_use = Instant::now();
            let ours = inner.generation == generation
                && matches!(inner.engine, Engine::Ready { worker: None, .. });
            let mut failed = false;
            let stale = if !ours {
                Some(worker)
            } else if worker.stopped() {
                let reason = match &ran {
                    Err(error) => format!("{error:#}"),
                    Ok(_) => "the dictation worker stopped".into(),
                };
                inner.engine = Engine::Failed(reason);
                failed = true;
                Some(worker)
            } else {
                if let Engine::Ready { worker: slot, .. } = &mut inner.engine {
                    *slot = Some(worker);
                }
                None
            };
            self.changed.notify_all();
            (stale, failed)
        };
        drop(stale);
        if failed {
            self.announce();
        }
        let transcript = ran.map_err(|error| format!("{error:#}"))?;
        Ok(DictationText {
            id: None,
            text: transcript.text,
            ms: transcript.ms,
            audio_ms: u64::try_from(audio.as_millis()).unwrap_or(u64::MAX),
        })
    }

    /// List the devices again with a worker of their own (the engine
    /// downloaded first if missing); a loaded worker's list stands.
    pub fn list_devices(self: &Arc<Self>) -> Result<(), String> {
        {
            let inner = self.lock();
            if let Engine::Ready { .. } = inner.engine {
                return Ok(());
            }
            if inner.settings.engine == EngineKind::GentleVoice {
                return Err(NOT_YET.into());
            }
        }
        let bundle = native_bundle()?;
        self.ensure(Target::Native)?;
        let program = (self.parts.program)().map_err(|error| format!("{error:#}"))?;
        let devices = worker::list_devices(
            program,
            &fetch::native_dir(&self.state, bundle),
            self.parts.load_timeout,
        )
        .map_err(|error| format!("{error:#}"))?;
        self.lock().devices = devices;
        self.announce();
        Ok(())
    }

    /// Download the catalog model `id`, and the engine with it when
    /// missing; `done` is told how the model's download ended.
    pub fn download(self: &Arc<Self>, id: &str, done: Done) -> Result<(), String> {
        let model = catalog::model(id).ok_or_else(|| format!("{id} is not a dictation model"))?;
        self.fetch(
            Target::Native,
            Box::new(|ended| {
                if let Err(error) = ended {
                    eprintln!("dictation: {error}");
                }
            }),
        );
        self.fetch(Target::Model(model), done);
        Ok(())
    }

    /// Delete the downloaded model `id`: refused while it is loaded; its
    /// download, queued or under way, is stopped first.
    pub fn delete(&self, id: &str) -> Result<(), String> {
        let model = catalog::model(id).ok_or_else(|| format!("{id} is not a dictation model"))?;
        if self.lock().engine.model() == Some(model.id) {
            return Err(format!("{} is loaded; unload it first", model.label));
        }
        let target = Target::Model(model);
        let mut queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        let dropped = if queue.pending.contains(&target) {
            queue.pending.retain(|pending| *pending != target);
            queue.take_waiters(|waited| waited == target)
        } else {
            Vec::new()
        };
        if queue.running == Some(target) {
            queue.cancel.store(true, Ordering::SeqCst);
            while queue.running == Some(target) {
                queue = self
                    .queue_changed
                    .wait(queue)
                    .unwrap_or_else(PoisonError::into_inner);
            }
        }
        // Under the queue's lock: no download of it starts meanwhile.
        let deleted = fetch::delete_model(&self.state, id);
        drop(queue);
        for done in dropped {
            done(Err(
                "the download was cancelled: the model was deleted".into()
            ));
        }
        self.announce();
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

    /// The server stops: downloads stop, the worker is killed, and anyone
    /// waiting is told.
    pub fn shutdown(&self) {
        self.stopping.store(true, Ordering::SeqCst);
        self.cancel();
        let unloaded = self.reset(&mut self.lock());
        drop(unloaded);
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

    /// Unload: the engine is unloaded at once, and a load or transcription
    /// under way finds a new generation when it ends and drops its worker.
    /// An idle worker comes back, to be dropped (killed) out of the lock.
    fn reset(&self, inner: &mut Inner) -> Option<Box<WorkerProcess>> {
        inner.generation += 1;
        let worker = match std::mem::replace(&mut inner.engine, Engine::Unloaded) {
            Engine::Ready { worker, .. } => worker,
            _ => None,
        };
        self.changed.notify_all();
        worker
    }

    /// What loading the model `settings` choose takes, or why it can't be.
    fn plan(&self, settings: &DictationSettings) -> Result<Plan, String> {
        if settings.engine == EngineKind::GentleVoice {
            return Err(NOT_YET.into());
        }
        let id = settings
            .model
            .as_deref()
            .ok_or("choose a dictation model first")?;
        let model = catalog::model(id)
            .ok_or_else(|| format!("{id} is not a dictation model; choose one from the catalog"))?;
        if !fetch::is_installed(&self.state, model) {
            return Err(format!(
                "the model {} ({id}) is not downloaded; download it first",
                model.label
            ));
        }
        let bundle = native_bundle()?;
        Ok(Plan {
            model,
            path: fetch::model_path(&self.state, model),
            native: fetch::native_dir(&self.state, bundle),
            device: settings.device.clone(),
        })
    }

    /// Mark the engine loading and load it on a thread of its own.
    fn start_load(self: &Arc<Self>, inner: &mut Inner) -> Result<(), String> {
        let plan = self.plan(&inner.settings)?;
        inner.generation += 1;
        let generation = inner.generation;
        inner.engine = Engine::Loading {
            model: plan.model.id,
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
            let program = (self.parts.program)().map_err(|error| format!("{error:#}"))?;
            WorkerProcess::spawn(
                program,
                &plan.native,
                &plan.path,
                &plan.device,
                self.parts.load_timeout,
            )
            .map_err(|error| format!("{error:#}"))
        });
        let stale = {
            let mut inner = self.lock();
            if inner.generation != generation {
                started.ok()
            } else {
                match started {
                    Ok(worker) => {
                        let loaded = worker.loaded().clone();
                        eprintln!(
                            "dictation: {} loaded on {} ({}) in {} ms, warm-up {} ms{}",
                            plan.model.id,
                            loaded.device,
                            loaded.backend,
                            loaded.ms,
                            loaded.warmup_ms,
                            loaded
                                .fallback
                                .as_ref()
                                .map(|why| format!(", on the CPU: {why}"))
                                .unwrap_or_default()
                        );
                        inner.devices = worker.devices().to_vec();
                        inner.last_use = Instant::now();
                        inner.engine = Engine::Ready {
                            model: plan.model.id,
                            worker: Some(Box::new(worker)),
                            loaded,
                        };
                    }
                    Err(reason) => {
                        eprintln!("dictation: {reason}");
                        inner.engine = Engine::Failed(reason);
                    }
                }
                self.changed.notify_all();
                None
            }
        };
        drop(stale);
        self.announce();
    }

    /// Take the worker for one transcription, with the language and style
    /// it runs in: waiting for a load or another transcription, and
    /// starting a load when the model isn't loaded. A load waited for that
    /// fails is the answer; a failure found before is retried.
    fn acquire(
        self: &Arc<Self>,
        language: Option<&str>,
    ) -> Result<(Box<WorkerProcess>, u64, Option<String>, Style), String> {
        enum Next {
            Take,
            Wait,
            Fail(String),
            Load,
        }
        let mut waited = None;
        let mut inner = self.lock();
        loop {
            if self.stopping.load(Ordering::SeqCst) {
                return Err("the server is stopping".into());
            }
            let generation = inner.generation;
            let next = match &inner.engine {
                Engine::Ready {
                    worker: Some(_), ..
                } => Next::Take,
                Engine::Ready { worker: None, .. } => Next::Wait,
                Engine::Loading { .. } => {
                    waited = Some(generation);
                    Next::Wait
                }
                Engine::Failed(reason) if waited == Some(generation) => Next::Fail(reason.clone()),
                Engine::Unloaded | Engine::Failed(_) => Next::Load,
            };
            match next {
                Next::Take => {
                    let Engine::Ready { worker, .. } = &mut inner.engine else {
                        unreachable!("the engine was ready");
                    };
                    let worker = worker.take().expect("the worker was there");
                    inner.last_use = Instant::now();
                    let language = language
                        .map(String::from)
                        .or_else(|| inner.settings.language.clone());
                    return Ok((worker, generation, language, inner.settings.style));
                }
                Next::Fail(reason) => return Err(reason),
                Next::Load => {
                    self.start_load(&mut inner)?;
                    waited = Some(inner.generation);
                    continue;
                }
                Next::Wait => {}
            }
            inner = self
                .changed
                .wait(inner)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Unload the model if it has been idle long enough.
    fn unload_if_idle(&self) {
        let unloaded = {
            let mut inner = self.lock();
            let idle = matches!(
                inner.engine,
                Engine::Ready {
                    worker: Some(_),
                    ..
                }
            );
            (idle && self.due(inner.settings.unload_after, inner.last_use.elapsed()))
                .then(|| self.reset(&mut inner))
        };
        if let Some(worker) = unloaded {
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
            Target::Native => {
                native_bundle().is_ok_and(|bundle| fetch::native_ready(&self.state, bundle))
            }
            Target::Model(model) => fetch::is_installed(&self.state, model),
        }
    }

    /// Download `target`, telling `done`: joining its download when it is
    /// queued or under way, else queuing it.
    fn fetch(self: &Arc<Self>, target: Target, done: Done) {
        if self.present(target) {
            done(Ok(()));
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
    }
}

#[cfg(test)]
mod tests;
