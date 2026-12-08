//! transcribe.cpp, loaded at run time from the prebuilt native bundle the
//! server downloads (`<state>/dictation/native-0.6.0-<lane>/`), through our
//! own minimal view of its C API (`include/transcribe.h` of v0.6.0). Only
//! the dictation worker loads it, so a crash in the engine or a GPU driver
//! ends that child, never the server.
//!
//! The library is pre-1.0 and its layouts may change between releases, so
//! [`Engine::open`] refuses any version but [`VERSION`] (the release the
//! catalog downloads) and any struct whose
//! size differs from ours, before it builds one. Every params struct is
//! filled by the library's own `_init` function, then changed field by
//! field.
//!
//! Language identification (`include/transcribe/langid.h` of v0.6.0, the
//! LANGID role) runs on a model of its own ([`Engine::load_langid`]): the
//! dictation models serve only the ASR role.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::sync::Mutex;

use anyhow::{Context, Result, anyhow, bail};
use libloading::Library;
use pi_rpc::remote::dictation::Style;

use super::catalog::NATIVE_VERSION as VERSION;
use super::worker::{DeviceType, EngineDevice};

/// The library's file name in the bundle.
#[cfg(target_os = "windows")]
const LIBRARY: &str = "transcribe.dll";
#[cfg(target_os = "macos")]
const LIBRARY: &str = "libtranscribe.dylib";
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
const LIBRARY: &str = "libtranscribe.so";

// `transcribe_status`, `transcribe_abi_struct`, `transcribe_log_level`,
// `transcribe_backend_request`, `transcribe_device_type`,
// `transcribe_transcript_style` and `transcribe_feature` values used here,
// as include/transcribe.h of v0.6.0 numbers them.
const OK: c_int = 0;
/// `TRANSCRIBE_ERR_BACKEND = 8` (include/transcribe.h v0.6.0, line 206):
/// the backend or its driver failed, so another device may still work.
const ERR_BACKEND: c_int = 8;
const STYLE_DEFAULT: c_int = 0;
const STYLE_VERBATIM: c_int = 1;
const STYLE_CLEAN: c_int = 2;
const FEATURE_TRANSCRIPT_STYLE: c_int = 11;
const ABI_MODEL_LOAD_PARAMS: c_int = 0;
const ABI_SESSION_PARAMS: c_int = 1;
const ABI_RUN_PARAMS: c_int = 2;
const ABI_CAPABILITIES: c_int = 4;
const ABI_DEVICE_INFO: c_int = 13;
const ABI_BACKEND_INIT_PARAMS: c_int = 15;
const ABI_LANGID_INFO: c_int = 19;
const ABI_LANGID_SESSION_PARAMS: c_int = 20;
const ABI_LANGID_PARAMS: c_int = 21;
const ABI_LANGID_RESULT: c_int = 22;
const ABI_LANGID_CANDIDATE: c_int = 23;
/// `TRANSCRIBE_ROLE_LANGID = 1u << 2`.
const ROLE_LANGID: u32 = 1 << 2;
const LOG_WARN: c_int = 2;
const LOG_ERROR: c_int = 3;
const BACKEND_AUTO: c_int = 0;
const BACKEND_CPU: c_int = 1;

#[repr(C)]
struct ModelLoadParams {
    struct_size: u64,
    backend: c_int,
    device: *mut c_void,
    no_mmap: bool,
    metadata_only: bool,
}

#[repr(C)]
struct SessionParams {
    struct_size: u64,
    n_threads: c_int,
    kv_type: c_int,
    n_ctx: i32,
}

#[repr(C)]
struct RunParams {
    struct_size: u64,
    task: c_int,
    timestamps: c_int,
    pnc: c_int,
    itn: c_int,
    diarize: c_int,
    language: *const c_char,
    target_language: *const c_char,
    keep_special_tags: bool,
    family: *const c_void,
    spec_k_drafts: i32,
    vocabulary: *const *const c_char,
    n_vocabulary: i32,
    prompt: *const c_char,
    prefix: *const c_char,
    transcript_style: c_int,
}

#[repr(C)]
struct DeviceInfo {
    struct_size: u64,
    name: *const c_char,
    description: *const c_char,
    kind: *const c_char,
    device_id: *const c_char,
    memory_total: u64,
    memory_free: u64,
    device_type: c_int,
    device_uuid: *const c_char,
}

#[repr(C)]
struct BackendInitParams {
    struct_size: u64,
    artifact_dir: *const c_char,
    allowed_backends: u32,
}

/// `struct transcribe_capabilities`.
#[repr(C)]
struct Capabilities {
    struct_size: u64,
    native_sample_rate: i32,
    n_languages: c_int,
    languages: *const *const c_char,
    max_timestamp_kind: c_int,
    supports_language_detect: bool,
    supports_translate: bool,
    supports_streaming: bool,
    supports_spec_decode: bool,
    max_audio_ms: i64,
    n_translate_target_languages: c_int,
    translate_target_languages: *const *const c_char,
}

/// `struct transcribe_langid_info`.
#[repr(C)]
struct LangidInfo {
    struct_size: u64,
    sample_rate: i32,
    n_labels: i32,
    min_audio_ms: i32,
    max_audio_ms: i32,
}

/// `struct transcribe_langid_session_params`.
#[repr(C)]
struct LangidSessionParams {
    struct_size: u64,
    n_threads: i32,
}

/// `struct transcribe_langid_params`.
#[repr(C)]
struct LangidParams {
    struct_size: u64,
    allowed: *const *const c_char,
    n_allowed: i32,
}

/// `struct transcribe_langid_result`.
#[repr(C)]
struct LangidResult {
    struct_size: u64,
    n_candidates: i32,
    allowed_mass: f32,
}

/// `struct transcribe_langid_candidate`.
#[repr(C)]
struct LangidCandidate {
    struct_size: u64,
    index: i32,
    code: *const c_char,
    name: *const c_char,
    p: f32,
    logit: f32,
}

type LogCallback = extern "C" fn(c_int, *const c_char, *mut c_void);

/// The library's functions this module calls, copied out of it once. They
/// stay valid because the library is never unloaded (see [`Engine::open`]).
/// Those about languages come in parts of their own, each left out (with
/// why) when the library lacks one of its functions or its structs differ
/// from ours: dictation then works without it.
struct Api {
    version: unsafe extern "C" fn() -> *const c_char,
    abi_struct_size: unsafe extern "C" fn(c_int) -> usize,
    status_string: unsafe extern "C" fn(c_int) -> *const c_char,
    log_set: unsafe extern "C" fn(Option<LogCallback>, *mut c_void),
    backend_init_params_init: unsafe extern "C" fn(*mut BackendInitParams),
    init_backends_ex: unsafe extern "C" fn(*const BackendInitParams) -> c_int,
    device_count: unsafe extern "C" fn() -> c_int,
    device_get: unsafe extern "C" fn(c_int) -> *mut c_void,
    device_info_init: unsafe extern "C" fn(*mut DeviceInfo),
    device_get_info: unsafe extern "C" fn(*mut c_void, *mut DeviceInfo) -> c_int,
    model_load_params_init: unsafe extern "C" fn(*mut ModelLoadParams),
    session_params_init: unsafe extern "C" fn(*mut SessionParams),
    run_params_init: unsafe extern "C" fn(*mut RunParams),
    open: unsafe extern "C" fn(
        *const c_char,
        *const ModelLoadParams,
        *const SessionParams,
        *mut *mut c_void,
    ) -> c_int,
    get_model: unsafe extern "C" fn(*const c_void) -> *const c_void,
    model_supports: unsafe extern "C" fn(*const c_void, c_int) -> bool,
    model_backend: unsafe extern "C" fn(*const c_void) -> *const c_char,
    model_device: unsafe extern "C" fn(*const c_void) -> *mut c_void,
    run: unsafe extern "C" fn(*mut c_void, *const f32, c_int, *const RunParams) -> c_int,
    full_text: unsafe extern "C" fn(*const c_void) -> *const c_char,
    session_free: unsafe extern "C" fn(*mut c_void),
    /// The codes a model takes as a hint, and the language it detected;
    /// else why not.
    languages: Result<LanguageApi, String>,
    /// Language identification; else why not.
    langid: Result<LangidApi, String>,
}

/// What a model can do with languages (`transcribe_capabilities`) and the
/// language it detected.
struct LanguageApi {
    capabilities_init: unsafe extern "C" fn(*mut Capabilities),
    model_get_capabilities: unsafe extern "C" fn(*const c_void, *mut Capabilities) -> c_int,
    detected_language: unsafe extern "C" fn(*const c_void) -> *const c_char,
}

/// Language identification (include/transcribe/langid.h).
struct LangidApi {
    model_load_file:
        unsafe extern "C" fn(*const c_char, *const ModelLoadParams, *mut *mut c_void) -> c_int,
    model_free: unsafe extern "C" fn(*mut c_void),
    model_roles: unsafe extern "C" fn(*const c_void) -> u32,
    langid_info_init: unsafe extern "C" fn(*mut LangidInfo),
    langid_session_params_init: unsafe extern "C" fn(*mut LangidSessionParams),
    langid_params_init: unsafe extern "C" fn(*mut LangidParams),
    langid_result_init: unsafe extern "C" fn(*mut LangidResult),
    langid_candidate_init: unsafe extern "C" fn(*mut LangidCandidate),
    langid_get_info: unsafe extern "C" fn(*const c_void, *mut LangidInfo) -> c_int,
    langid_label_index: unsafe extern "C" fn(*const c_void, *const c_char) -> i32,
    langid_session_init:
        unsafe extern "C" fn(*mut c_void, *const LangidSessionParams, *mut *mut c_void) -> c_int,
    langid_run: unsafe extern "C" fn(*mut c_void, *const f32, c_int, *const LangidParams) -> c_int,
    langid_get_result: unsafe extern "C" fn(*const c_void, *mut LangidResult) -> c_int,
    langid_get_candidate: unsafe extern "C" fn(*const c_void, c_int, *mut LangidCandidate) -> c_int,
    langid_session_free: unsafe extern "C" fn(*mut c_void),
}

/// transcribe.cpp, loaded from one bundle folder with its backends
/// registered.
pub struct Engine {
    api: Api,
    dir: PathBuf,
}

/// The engine this process opened: transcribe.cpp registers its backends
/// once per process.
static OPENED: Mutex<Option<&'static Engine>> = Mutex::new(None);

/// The last ERROR line the library logged, for the next failure's message.
static LAST_ERROR: Mutex<Option<String>> = Mutex::new(None);

impl Engine {
    /// Load `libtranscribe` from the bundle in `dir`, check it is the
    /// release this view matches, and register the backends shipped next
    /// to it. Opening the same folder again gives the same engine; another
    /// folder in the same process is refused.
    pub fn open(dir: &Path) -> Result<&'static Engine> {
        let dir = dunce::canonicalize(dir)
            .with_context(|| format!("no transcribe.cpp bundle at {}", dir.display()))?;
        let mut opened = OPENED.lock().unwrap_or_else(|poison| poison.into_inner());
        if let Some(engine) = *opened {
            if engine.dir == dir {
                return Ok(engine);
            }
            bail!(
                "transcribe.cpp is already loaded from {}",
                engine.dir.display()
            );
        }
        let path = dir.join(LIBRARY);
        let library = load(&path)?;
        let api = Api::resolve(&library, &path)?;
        // The backends it registers can't be unloaded safely, and the
        // functions in `api` point into it: it stays for the process.
        std::mem::forget(library);
        let mut engine = Engine { api, dir };
        engine.check()?;
        // Said once: the engine is opened once per worker.
        for (part, missing) in [
            ("language hints", engine.api.languages.as_ref().err()),
            ("language identification", engine.api.langid.as_ref().err()),
        ] {
            if let Some(why) = missing {
                let _ = writeln!(std::io::stderr(), "dictation worker: no {part}: {why}");
            }
        }
        let engine: &'static Engine = Box::leak(Box::new(engine));
        engine.start()?;
        *opened = Some(engine);
        Ok(engine)
    }

    /// Why this library can't identify languages, if it can't (a function
    /// or a struct of langid.h that isn't as this build knows it).
    pub fn langid_unavailable(&self) -> Option<&str> {
        self.api.langid.as_ref().err().map(String::as_str)
    }

    /// Language identification's functions, or why there are none.
    fn langid_api(&self) -> Result<&LangidApi> {
        self.api
            .langid
            .as_ref()
            .map_err(|why| anyhow!("no language identification: {why}"))
    }

    /// Refuse a library that isn't [`VERSION`] or whose structs differ in
    /// size from ours; a part about languages whose structs differ is left
    /// out, saying why.
    fn check(&mut self) -> Result<()> {
        // SAFETY: `transcribe_version` takes nothing and returns a pointer to
        // a static NUL-terminated string (or, defensively, NULL).
        let version = unsafe { text((self.api.version)()) }.unwrap_or_default();
        if version != VERSION {
            bail!(
                "transcribe.cpp in {} is version {version:?}; this build needs {VERSION}",
                self.dir.display()
            );
        }
        let sizes = self.api.abi_struct_size;
        // SAFETY: `transcribe_abi_struct_size` only reads its integer
        // argument; an unknown id returns 0.
        let theirs = |which| unsafe { sizes(which) };
        let differs = |layouts: &[Layout]| {
            mismatch(layouts, theirs).map(|why| {
                format!(
                    "transcribe.cpp {VERSION} in {} does not match this build: {why}",
                    self.dir.display()
                )
            })
        };
        if let Some(why) = differs(&REQUIRED) {
            bail!(why);
        }
        if let (Ok(_), Some(why)) = (&self.api.languages, differs(&LANGUAGE_LAYOUTS)) {
            self.api.languages = Err(why);
        }
        if let (Ok(_), Some(why)) = (&self.api.langid, differs(&LANGID_LAYOUTS)) {
            self.api.langid = Err(why);
        }
        Ok(())
    }

    /// Route the library's log to ours and register the backends in the
    /// bundle folder.
    fn start(&self) -> Result<()> {
        // SAFETY: called once, before any backend or model exists, as the
        // header asks; `on_log` never unwinds and ignores its userdata.
        unsafe { (self.api.log_set)(Some(on_log), std::ptr::null_mut()) };
        let dir = c_path(&self.dir)?;
        // SAFETY: the struct's size was checked against the library's; its
        // `_init` fills every field before we change one.
        let mut params = unsafe {
            let mut params = std::mem::MaybeUninit::<BackendInitParams>::zeroed();
            (self.api.backend_init_params_init)(params.as_mut_ptr());
            params.assume_init()
        };
        params.artifact_dir = dir.as_ptr();
        take_error();
        // SAFETY: `params` is initialized and `dir` outlives the call; the
        // library copies the path. Same as `transcribe_init_backends(dir)`,
        // with every backend allowed.
        let status = unsafe { (self.api.init_backends_ex)(&params) };
        self.ok(status, "could not start transcribe.cpp's backends")
    }

    /// The devices a model can run on, in the library's order. One the
    /// library can't describe is left out (and logged), not the whole list.
    pub fn devices(&self) -> Vec<EngineDevice> {
        // SAFETY: takes nothing; the backends are registered.
        let count = unsafe { (self.api.device_count)() };
        list_devices(count, |index| self.device(index))
    }

    /// The device at `index`; `None` when the library has none there.
    fn device(&self, index: c_int) -> Result<Option<EngineDevice>> {
        // SAFETY: `index` is within the count the library gave.
        let device = unsafe { (self.api.device_get)(index) };
        if device.is_null() {
            return Ok(None);
        }
        let info = self.device_info(device)?;
        // SAFETY: the strings `info` points to are runtime-owned and live
        // for the process.
        let (name, description, kind, device_id, uuid) = unsafe {
            (
                text(info.name),
                text(info.description),
                text(info.kind),
                text(info.device_id),
                text(info.device_uuid),
            )
        };
        let kind = kind.unwrap_or_else(|| "unknown".into());
        Ok(Some(EngineDevice {
            id: device_key(uuid, device_id, &kind, index),
            index,
            name: name.unwrap_or_default(),
            description: description.unwrap_or_default(),
            kind,
            device_type: device_type(info.device_type),
            memory_total: info.memory_total,
        }))
    }

    fn device_info(&self, device: *mut c_void) -> Result<DeviceInfo> {
        // SAFETY: the struct's size was checked against the library's; its
        // `_init` fills every field, then the library fills it for a device
        // handle it handed out.
        let (status, info) = unsafe {
            let mut info = std::mem::MaybeUninit::<DeviceInfo>::zeroed();
            (self.api.device_info_init)(info.as_mut_ptr());
            let status = (self.api.device_get_info)(device, info.as_mut_ptr());
            (status, info.assume_init())
        };
        self.ok(status, "could not read a device")?;
        Ok(info)
    }

    /// Load the model at `model` on the device at `gpu` (an index from
    /// [`Engine::devices`]), or on the CPU when `None`, with at most
    /// `threads` CPU threads (0: the library's choice).
    pub fn load(
        &'static self,
        model: &Path,
        gpu: Option<i32>,
        threads: u16,
    ) -> Result<Session, Failure> {
        let path = c_path(model)?;
        let device = match gpu {
            // SAFETY: the library returns NULL for an index out of range.
            Some(index) => match unsafe { (self.api.device_get)(index) } {
                device if device.is_null() => {
                    return Err(anyhow!("device {index} is gone").into());
                }
                device => device,
            },
            None => std::ptr::null_mut(),
        };
        // SAFETY: both structs' sizes were checked against the library's;
        // their `_init` functions fill every field before we change one.
        let (mut load, mut session) = unsafe {
            let mut load = std::mem::MaybeUninit::<ModelLoadParams>::zeroed();
            (self.api.model_load_params_init)(load.as_mut_ptr());
            let mut session = std::mem::MaybeUninit::<SessionParams>::zeroed();
            (self.api.session_params_init)(session.as_mut_ptr());
            (load.assume_init(), session.assume_init())
        };
        // An exact device decides the backend under AUTO; no device under
        // CPU is the strict CPU backend.
        load.backend = if gpu.is_some() {
            BACKEND_AUTO
        } else {
            BACKEND_CPU
        };
        load.device = device;
        session.n_threads = c_int::from(threads);
        let mut handle = std::ptr::null_mut();
        take_error();
        // SAFETY: the path and both params outlive the call; `handle` is
        // only read when the library says it succeeded.
        let status = unsafe { (self.api.open)(path.as_ptr(), &load, &session, &mut handle) };
        self.ok(
            status,
            &format!("could not load the model {}", model.display()),
        )
        .map_err(|error| failure(status, error))?;
        let handle =
            NonNull::new(handle).ok_or_else(|| anyhow!("transcribe.cpp gave no session"))?;
        Ok(Session {
            engine: self,
            handle,
        })
    }

    /// Load the language identification model at `model` where
    /// [`Engine::load`] would put a model (`gpu`, or the CPU), with a
    /// session of the LANGID role; a model that doesn't serve that role is
    /// refused.
    pub fn load_langid(
        &'static self,
        model: &Path,
        gpu: Option<i32>,
        threads: u16,
    ) -> Result<LangId, Failure> {
        let api = &self.api;
        let ids = self.langid_api()?;
        let path = c_path(model)?;
        let device = match gpu {
            // SAFETY: the library returns NULL for an index out of range.
            Some(index) => match unsafe { (api.device_get)(index) } {
                device if device.is_null() => {
                    return Err(anyhow!("device {index} is gone").into());
                }
                device => device,
            },
            None => std::ptr::null_mut(),
        };
        // SAFETY: both structs' sizes were checked against the library's;
        // their `_init` functions fill every field before we change one.
        let (mut load, mut session) = unsafe {
            let mut load = std::mem::MaybeUninit::<ModelLoadParams>::zeroed();
            (api.model_load_params_init)(load.as_mut_ptr());
            let mut session = std::mem::MaybeUninit::<LangidSessionParams>::zeroed();
            (ids.langid_session_params_init)(session.as_mut_ptr());
            (load.assume_init(), session.assume_init())
        };
        load.backend = if gpu.is_some() {
            BACKEND_AUTO
        } else {
            BACKEND_CPU
        };
        load.device = device;
        session.n_threads = i32::from(threads);
        let mut handle = std::ptr::null_mut();
        take_error();
        // SAFETY: the path and params outlive the call; `handle` is only
        // read when the library says it succeeded.
        let status = unsafe { (ids.model_load_file)(path.as_ptr(), &load, &mut handle) };
        self.ok(
            status,
            &format!("could not load the model {}", model.display()),
        )
        .map_err(|error| failure(status, error))?;
        let model_handle =
            NonNull::new(handle).ok_or_else(|| anyhow!("transcribe.cpp gave no model"))?;
        // Freed with what follows if any of it fails.
        let mut langid = LangId {
            engine: self,
            api: ids,
            model: model_handle,
            session: None,
            min_audio_ms: 0,
        };
        // SAFETY: the model is live; the call only reads it.
        let roles = unsafe { (ids.model_roles)(model_handle.as_ptr()) };
        if roles & ROLE_LANGID == 0 {
            return Err(
                anyhow!("{} is not a language identification model", model.display()).into(),
            );
        }
        // SAFETY: the struct's size was checked against the library's; its
        // `_init` fills every field, then the library fills it from the
        // live model.
        let (status, info) = unsafe {
            let mut info = std::mem::MaybeUninit::<LangidInfo>::zeroed();
            (ids.langid_info_init)(info.as_mut_ptr());
            let status = (ids.langid_get_info)(model_handle.as_ptr(), info.as_mut_ptr());
            (status, info.assume_init())
        };
        self.ok(status, "could not read the language identification model")?;
        langid.min_audio_ms = info.min_audio_ms.max(0);
        let mut session_handle = std::ptr::null_mut();
        // SAFETY: the model is live and outlives the session (freed first
        // on drop); `session` outlives the call.
        let status = unsafe {
            (ids.langid_session_init)(model_handle.as_ptr(), &session, &mut session_handle)
        };
        self.ok(status, "could not start language identification")
            .map_err(|error| failure(status, error))?;
        langid.session = Some(
            NonNull::new(session_handle)
                .ok_or_else(|| anyhow!("transcribe.cpp gave no language identification"))?,
        );
        Ok(langid)
    }

    /// `status` as a result, with the library's own words and its last
    /// logged error.
    fn ok(&self, status: c_int, what: &str) -> Result<()> {
        if status == OK {
            return Ok(());
        }
        // SAFETY: `transcribe_status_string` accepts any int and returns a
        // static NUL-terminated string.
        let said = unsafe { text((self.api.status_string)(status)) }
            .unwrap_or_else(|| format!("status {status}"));
        match take_error() {
            Some(logged) => Err(anyhow!("{what}: {said} ({logged})")),
            None => Err(anyhow!("{what}: {said}")),
        }
    }
}

/// Why a model did not load, or a run failed.
#[derive(Debug)]
pub struct Failure {
    /// The backend or its driver failed (`TRANSCRIBE_ERR_BACKEND`), so
    /// another device may still work.
    pub backend: bool,
    pub error: anyhow::Error,
}

/// A call that answered `status`, told by `error`.
fn failure(status: c_int, error: anyhow::Error) -> Failure {
    Failure {
        backend: status == ERR_BACKEND,
        error,
    }
}

/// The `transcript_style` a run asks for: `style` where the model takes
/// one (`supported`), else the model's own, which never draws a warning.
fn transcript_style(style: Style, supported: bool) -> c_int {
    match (style, supported) {
        (_, false) => STYLE_DEFAULT,
        (Style::Verbatim, true) => STYLE_VERBATIM,
        (Style::Clean, true) => STYLE_CLEAN,
    }
}

impl From<anyhow::Error> for Failure {
    fn from(error: anyhow::Error) -> Self {
        Self {
            backend: false,
            error,
        }
    }
}

/// The devices `read` gives for each index below `count`, in order. One it
/// fails to read is skipped and logged, so one broken device doesn't hide
/// the others.
fn list_devices(
    count: c_int,
    mut read: impl FnMut(c_int) -> Result<Option<EngineDevice>>,
) -> Vec<EngineDevice> {
    (0..count)
        .filter_map(|index| {
            read(index).unwrap_or_else(|error| {
                let _ = writeln!(
                    std::io::stderr(),
                    "dictation worker: skipped device {index}: {error:#}"
                );
                None
            })
        })
        .collect()
}

/// A `transcribe_device_type`. One this view doesn't know is taken for a
/// host accelerator, which is never chosen to run a model, rather than for
/// a GPU it may not be.
fn device_type(raw: c_int) -> DeviceType {
    match raw {
        0 => DeviceType::Cpu,
        1 => DeviceType::Gpu,
        2 => DeviceType::Igpu,
        _ => DeviceType::Accel,
    }
}

/// A loaded model with its session, freed on drop.
pub struct Session {
    engine: &'static Engine,
    handle: NonNull<c_void>,
}

impl Session {
    /// The backend the model landed on, as the engine names it, such as `Vulkan1` or `CPU`.
    pub fn backend(&self) -> String {
        let api = &self.engine.api;
        // SAFETY: the session is live; the model it owns and the backend
        // name live as long as it does, and the name is copied here.
        unsafe { text((api.model_backend)((api.get_model)(self.handle.as_ptr()))) }
            .unwrap_or_else(|| "unknown".into())
    }

    /// The device the model runs on, as people know it.
    pub fn device(&self) -> String {
        let api = &self.engine.api;
        // SAFETY: the session is live and owns its model; the device handle
        // is runtime-owned (or NULL, checked below).
        let device = unsafe { (api.model_device)((api.get_model)(self.handle.as_ptr())) };
        if device.is_null() {
            return "unknown".into();
        }
        self.engine
            .device_info(device)
            .ok()
            // SAFETY: the strings are runtime-owned and live for the process.
            .and_then(|info| unsafe { text(info.description).or_else(|| text(info.name)) })
            .unwrap_or_else(|| "unknown".into())
    }

    /// The text spoken in `pcm` (16 kHz mono, -1.0 to 1.0), in `language`
    /// or the one the model detects, in `style` where the model supports
    /// it.
    pub fn run(
        &mut self,
        pcm: &[f32],
        language: Option<&str>,
        style: Style,
    ) -> Result<String, Failure> {
        let api = &self.engine.api;
        let samples = c_int::try_from(pcm.len())
            .ok()
            .filter(|&samples| samples > 0)
            .ok_or_else(|| anyhow!("no audio to transcribe"))?;
        let language = language
            .map(CString::new)
            .transpose()
            .context("the language has a NUL byte")?;
        // SAFETY: the struct's size was checked against the library's; its
        // `_init` fills every field before we change one.
        let mut params = unsafe {
            let mut params = std::mem::MaybeUninit::<RunParams>::zeroed();
            (api.run_params_init)(params.as_mut_ptr());
            params.assume_init()
        };
        if let Some(language) = &language {
            params.language = language.as_ptr();
        }
        // SAFETY: the session is live and owns its model; the probe only
        // reads it.
        let supported = unsafe {
            (api.model_supports)(
                (api.get_model)(self.handle.as_ptr()),
                FEATURE_TRANSCRIPT_STYLE,
            )
        };
        params.transcript_style = transcript_style(style, supported);
        take_error();
        // SAFETY: the session is live and used by this thread only; `pcm`
        // holds `samples` floats and, with `params` and the language, outlives
        // the call, which copies what it keeps.
        let status = unsafe { (api.run)(self.handle.as_ptr(), pcm.as_ptr(), samples, &params) };
        self.engine
            .ok(status, "transcription failed")
            .map_err(|error| failure(status, error))?;
        // SAFETY: the text belongs to the session and stays valid until the
        // next run; it is copied here.
        let text = unsafe { text((api.full_text)(self.handle.as_ptr())) };
        Ok(text.unwrap_or_default().trim().to_string())
    }

    /// The language the model says it detected on the last run; `None`
    /// when it was told one, or reports none.
    pub fn detected_language(&self) -> Option<String> {
        let languages = self.engine.api.languages.as_ref().ok()?;
        // SAFETY: the session is live; the string belongs to it until the
        // next run and is copied here.
        unsafe { text((languages.detected_language)(self.handle.as_ptr())) }
    }

    /// The language codes a hint may name, as the model advertises them
    /// (empty: it advertises none, or this library can't say, so it takes
    /// no hint).
    pub fn languages(&self) -> Result<Vec<String>> {
        let api = &self.engine.api;
        let Ok(languages) = &api.languages else {
            // Said when the engine opened.
            return Ok(Vec::new());
        };
        // SAFETY: the struct's size was checked against the library's; its
        // `_init` fills every field, then the library fills it from the
        // session's live model.
        let (status, caps) = unsafe {
            let mut caps = std::mem::MaybeUninit::<Capabilities>::zeroed();
            (languages.capabilities_init)(caps.as_mut_ptr());
            let status = (languages.model_get_capabilities)(
                (api.get_model)(self.handle.as_ptr()),
                caps.as_mut_ptr(),
            );
            (status, caps.assume_init())
        };
        self.engine
            .ok(status, "could not read what the model can do")?;
        let count = usize::try_from(caps.n_languages).unwrap_or_default();
        if caps.languages.is_null() {
            return Ok(Vec::new());
        }
        Ok((0..count)
            // SAFETY: `languages` holds `n_languages` NUL-terminated codes
            // owned by the model, which lives as long as the session.
            .filter_map(|index| unsafe { text(*caps.languages.add(index)) })
            .collect())
    }
}

/// A language identification model with its session, freed on drop.
pub struct LangId {
    engine: &'static Engine,
    api: &'static LangidApi,
    model: NonNull<c_void>,
    /// `None` only while it is being made.
    session: Option<NonNull<c_void>>,
    /// Shorter audio can't be identified.
    pub min_audio_ms: i32,
}

/// What language identification found among the codes it was allowed.
#[derive(Debug, Clone, PartialEq)]
pub struct Identified {
    /// The share of the probability over every language its allowed codes
    /// hold: low means the speech is probably in none of them.
    pub allowed_mass: f32,
    /// The allowed labels' indexes, most likely first.
    pub ranked: Vec<i32>,
}

impl LangId {
    /// The model's label for `code` (or an alias it knows), if it has one.
    pub fn label(&self, code: &str) -> Option<i32> {
        let code = CString::new(code).ok()?;
        // SAFETY: the model is live; `code` outlives the call.
        let index = unsafe { (self.api.langid_label_index)(self.model.as_ptr(), code.as_ptr()) };
        (index >= 0).then_some(index)
    }

    /// Identify the language of `pcm` (16 kHz mono) among `allowed`
    /// (codes the model knows).
    pub fn run(&mut self, pcm: &[f32], allowed: &[&str]) -> Result<Identified> {
        let api = self.api;
        let session = self.session.context("no language identification session")?;
        let samples = c_int::try_from(pcm.len())
            .ok()
            .filter(|&samples| samples > 0)
            .context("no audio to identify")?;
        let codes = allowed
            .iter()
            .map(|code| CString::new(*code))
            .collect::<Result<Vec<_>, _>>()
            .context("a language has a NUL byte")?;
        let pointers: Vec<*const c_char> = codes.iter().map(|code| code.as_ptr()).collect();
        // SAFETY: the struct's size was checked against the library's; its
        // `_init` fills every field before we change one.
        let mut params = unsafe {
            let mut params = std::mem::MaybeUninit::<LangidParams>::zeroed();
            (api.langid_params_init)(params.as_mut_ptr());
            params.assume_init()
        };
        if !pointers.is_empty() {
            params.allowed = pointers.as_ptr();
            params.n_allowed = i32::try_from(pointers.len()).context("too many languages")?;
        }
        take_error();
        // SAFETY: the session is live and used by this thread only; `pcm`,
        // `params` and the codes it points to outlive the call, which
        // borrows them only for its length.
        let status = unsafe { (api.langid_run)(session.as_ptr(), pcm.as_ptr(), samples, &params) };
        self.engine.ok(status, "language identification failed")?;
        // SAFETY: as above; the library fills the initialized struct.
        let (status, result) = unsafe {
            let mut result = std::mem::MaybeUninit::<LangidResult>::zeroed();
            (api.langid_result_init)(result.as_mut_ptr());
            let status = (api.langid_get_result)(session.as_ptr(), result.as_mut_ptr());
            (status, result.assume_init())
        };
        self.engine
            .ok(status, "could not read the language found")?;
        let mut ranked = Vec::new();
        for index in 0..result.n_candidates.max(0) {
            // SAFETY: as above; an index out of range is a zeroed row.
            let (status, candidate) = unsafe {
                let mut candidate = std::mem::MaybeUninit::<LangidCandidate>::zeroed();
                (api.langid_candidate_init)(candidate.as_mut_ptr());
                let status =
                    (api.langid_get_candidate)(session.as_ptr(), index, candidate.as_mut_ptr());
                (status, candidate.assume_init())
            };
            self.engine
                .ok(status, "could not read the language found")?;
            if !candidate.code.is_null() {
                ranked.push(candidate.index);
            }
        }
        Ok(Identified {
            allowed_mass: result.allowed_mass,
            ranked,
        })
    }
}

impl Drop for LangId {
    fn drop(&mut self) {
        let api = self.api;
        // SAFETY: the session (if made) borrows the model, so it goes
        // first; neither is used again.
        unsafe {
            if let Some(session) = self.session.take() {
                (api.langid_session_free)(session.as_ptr());
            }
            (api.model_free)(self.model.as_ptr());
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: the session came from `transcribe_open`, so freeing it also
        // frees its model; it is not used again.
        unsafe { (self.engine.api.session_free)(self.handle.as_ptr()) };
    }
}

/// Finds a function of the library by its NUL-terminated name: its
/// address, or why not.
type Lookup<'a> = &'a dyn Fn(&[u8]) -> Result<*mut c_void>;

impl Api {
    /// The functions of `library`, opened from `path`. A missing one is
    /// named once: the loader's own words (which name it again, or only
    /// say it wasn't found) are left out.
    fn resolve(library: &Library, path: &Path) -> Result<Self> {
        let lookup = |name: &[u8]| {
            // SAFETY: only the symbol's address is read; it is cast to the
            // header's type of `name` by `function`.
            unsafe { library.get::<*mut c_void>(name) }
                .map(|address| *address)
                .map_err(|_| {
                    let name = String::from_utf8_lossy(&name[..name.len() - 1]);
                    anyhow!("{} has no function {name}", path.display())
                })
        };
        Self::find(&lookup)
    }

    /// The functions `lookup` finds: those about languages, by part, may be
    /// missing; any other is needed.
    fn find(lookup: Lookup<'_>) -> Result<Self> {
        let f = |name: &[u8]| function_address(lookup, name);
        // SAFETY (each `function`): the type asked for is the field's, the
        // `unsafe extern "C" fn` type of the header's declaration of that
        // name.
        unsafe {
            Ok(Self {
                version: function(f(b"transcribe_version\0")?),
                abi_struct_size: function(f(b"transcribe_abi_struct_size\0")?),
                status_string: function(f(b"transcribe_status_string\0")?),
                log_set: function(f(b"transcribe_log_set\0")?),
                backend_init_params_init: function(f(b"transcribe_backend_init_params_init\0")?),
                init_backends_ex: function(f(b"transcribe_init_backends_ex\0")?),
                device_count: function(f(b"transcribe_device_count\0")?),
                device_get: function(f(b"transcribe_device_get\0")?),
                device_info_init: function(f(b"transcribe_device_info_init\0")?),
                device_get_info: function(f(b"transcribe_device_get_info\0")?),
                model_load_params_init: function(f(b"transcribe_model_load_params_init\0")?),
                session_params_init: function(f(b"transcribe_session_params_init\0")?),
                run_params_init: function(f(b"transcribe_run_params_init\0")?),
                open: function(f(b"transcribe_open\0")?),
                get_model: function(f(b"transcribe_get_model\0")?),
                model_supports: function(f(b"transcribe_model_supports\0")?),
                model_backend: function(f(b"transcribe_model_backend\0")?),
                model_device: function(f(b"transcribe_model_device\0")?),
                run: function(f(b"transcribe_run\0")?),
                full_text: function(f(b"transcribe_full_text\0")?),
                session_free: function(f(b"transcribe_session_free\0")?),
                languages: LanguageApi::find(lookup).map_err(|why| format!("{why:#}")),
                langid: LangidApi::find(lookup).map_err(|why| format!("{why:#}")),
            })
        }
    }
}

impl LanguageApi {
    fn find(lookup: Lookup<'_>) -> Result<Self> {
        let f = |name: &[u8]| function_address(lookup, name);
        // SAFETY: as in `Api::find`.
        unsafe {
            Ok(Self {
                capabilities_init: function(f(b"transcribe_capabilities_init\0")?),
                model_get_capabilities: function(f(b"transcribe_model_get_capabilities\0")?),
                detected_language: function(f(b"transcribe_detected_language\0")?),
            })
        }
    }
}

impl LangidApi {
    fn find(lookup: Lookup<'_>) -> Result<Self> {
        let f = |name: &[u8]| function_address(lookup, name);
        // SAFETY: as in `Api::find`.
        unsafe {
            Ok(Self {
                model_load_file: function(f(b"transcribe_model_load_file\0")?),
                model_free: function(f(b"transcribe_model_free\0")?),
                model_roles: function(f(b"transcribe_model_roles\0")?),
                langid_info_init: function(f(b"transcribe_langid_info_init\0")?),
                langid_session_params_init: function(f(
                    b"transcribe_langid_session_params_init\0",
                )?),
                langid_params_init: function(f(b"transcribe_langid_params_init\0")?),
                langid_result_init: function(f(b"transcribe_langid_result_init\0")?),
                langid_candidate_init: function(f(b"transcribe_langid_candidate_init\0")?),
                langid_get_info: function(f(b"transcribe_langid_get_info\0")?),
                langid_label_index: function(f(b"transcribe_langid_label_index\0")?),
                langid_session_init: function(f(b"transcribe_langid_session_init\0")?),
                langid_run: function(f(b"transcribe_langid_run\0")?),
                langid_get_result: function(f(b"transcribe_langid_get_result\0")?),
                langid_get_candidate: function(f(b"transcribe_langid_get_candidate\0")?),
                langid_session_free: function(f(b"transcribe_langid_session_free\0")?),
            })
        }
    }
}

/// The address of the function named `name` (NUL-terminated), as `lookup`
/// finds it; NULL is none. Its version is not known yet, so a missing one
/// is told against the file.
fn function_address(lookup: Lookup<'_>, name: &[u8]) -> Result<*mut c_void> {
    let address = lookup(name)?;
    if address.is_null() {
        let name = String::from_utf8_lossy(&name[..name.len() - 1]);
        bail!("the library's function {name} is NULL");
    }
    Ok(address)
}

/// A function's address as the function pointer type `T`.
///
/// # Safety
///
/// `T` is the `unsafe extern "C" fn` type of the function at `address`,
/// which stays loaded for as long as the result is used (the library is,
/// for the process).
unsafe fn function<T: Copy>(address: *mut c_void) -> T {
    const { assert!(size_of::<T>() == size_of::<*mut c_void>()) };
    // SAFETY: same size, checked above; the type is the caller's promise.
    unsafe { std::mem::transmute_copy::<*mut c_void, T>(&address) }
}

/// A struct this view has: its `transcribe_abi_struct` id, its name, and
/// its size here.
type Layout = (c_int, &'static str, usize);

/// The structs dictation can't do without.
const REQUIRED: [Layout; 5] = [
    (
        ABI_MODEL_LOAD_PARAMS,
        "transcribe_model_load_params",
        size_of::<ModelLoadParams>(),
    ),
    (
        ABI_SESSION_PARAMS,
        "transcribe_session_params",
        size_of::<SessionParams>(),
    ),
    (
        ABI_RUN_PARAMS,
        "transcribe_run_params",
        size_of::<RunParams>(),
    ),
    (
        ABI_DEVICE_INFO,
        "transcribe_device_info",
        size_of::<DeviceInfo>(),
    ),
    (
        ABI_BACKEND_INIT_PARAMS,
        "transcribe_backend_init_params",
        size_of::<BackendInitParams>(),
    ),
];

/// The structs of [`LanguageApi`].
const LANGUAGE_LAYOUTS: [Layout; 1] = [(
    ABI_CAPABILITIES,
    "transcribe_capabilities",
    size_of::<Capabilities>(),
)];

/// The structs of [`LangidApi`] (with [`REQUIRED`]'s load params).
const LANGID_LAYOUTS: [Layout; 5] = [
    (
        ABI_LANGID_INFO,
        "transcribe_langid_info",
        size_of::<LangidInfo>(),
    ),
    (
        ABI_LANGID_SESSION_PARAMS,
        "transcribe_langid_session_params",
        size_of::<LangidSessionParams>(),
    ),
    (
        ABI_LANGID_PARAMS,
        "transcribe_langid_params",
        size_of::<LangidParams>(),
    ),
    (
        ABI_LANGID_RESULT,
        "transcribe_langid_result",
        size_of::<LangidResult>(),
    ),
    (
        ABI_LANGID_CANDIDATE,
        "transcribe_langid_candidate",
        size_of::<LangidCandidate>(),
    ),
];

/// The first of `layouts` whose size the library reports (`theirs`)
/// differs from ours, told.
fn mismatch(layouts: &[Layout], theirs: impl Fn(c_int) -> usize) -> Option<String> {
    layouts.iter().find_map(|&(which, name, ours)| {
        let theirs = theirs(which);
        (theirs != ours).then(|| format!("struct {name} is {theirs} bytes there and {ours} here"))
    })
}

/// Open the library file. On Windows its dependent DLLs (`ggml*.dll`) are
/// looked up in its own folder first.
fn load(path: &Path) -> Result<Library> {
    let missing = || format!("could not load {}", path.display());
    #[cfg(windows)]
    {
        use libloading::os::windows;
        // SAFETY: loading runs the DLL's initializers; this is the
        // checksum-pinned transcribe.cpp bundle the server downloaded.
        let library = unsafe {
            windows::Library::load_with_flags(
                path,
                windows::LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR
                    | windows::LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
            )
        }
        .with_context(missing)?;
        Ok(library.into())
    }
    #[cfg(not(windows))]
    {
        // SAFETY: loading runs the library's initializers; this is the
        // checksum-pinned transcribe.cpp bundle the server downloaded. Its
        // `$ORIGIN` / `@loader_path` run path finds the `libggml*` next to
        // it.
        unsafe { Library::new(path) }.with_context(missing)
    }
}

/// The stable id of a device: its UUID, else its hardware id, else its
/// kind and place in the list.
fn device_key(uuid: Option<String>, device_id: Option<String>, kind: &str, index: i32) -> String {
    uuid.or(device_id)
        .unwrap_or_else(|| format!("{kind}:{index}"))
}

/// A path as the UTF-8 C string the library takes.
fn c_path(path: &Path) -> Result<CString> {
    let text = path
        .to_str()
        .with_context(|| format!("{} is not a UTF-8 path", path.display()))?;
    CString::new(text).with_context(|| format!("{} has a NUL byte", path.display()))
}

/// A borrowed C string as an owned one; `None` for NULL or empty.
///
/// # Safety
///
/// `pointer` is NULL or points to a NUL-terminated string valid for the call.
unsafe fn text(pointer: *const c_char) -> Option<String> {
    if pointer.is_null() {
        return None;
    }
    // SAFETY: not NULL, and NUL-terminated per the caller's promise.
    let text = unsafe { CStr::from_ptr(pointer) }.to_string_lossy();
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// Forget the last logged error, before a call whose failure we report.
fn take_error() -> Option<String> {
    LAST_ERROR
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .take()
}

/// The library's log: warnings and errors go to the worker's stderr (the
/// server's log); the last error is kept for the next failure's message.
/// Called from any thread; never unwinds.
extern "C" fn on_log(level: c_int, message: *const c_char, _userdata: *mut c_void) {
    if level != LOG_WARN && level != LOG_ERROR {
        return;
    }
    // SAFETY: the library passes a NUL-terminated message valid for the call.
    let Some(message) = (unsafe { text(message) }) else {
        return;
    };
    let _ = writeln!(std::io::stderr(), "transcribe.cpp: {message}");
    if level == LOG_ERROR {
        *LAST_ERROR
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = Some(message);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_is_known_by_its_uuid_then_its_hardware_id_then_its_place() {
        assert_eq!(
            device_key(
                Some("8f1c".into()),
                Some("0000:03:00.0".into()),
                "vulkan",
                1
            ),
            "8f1c"
        );
        assert_eq!(
            device_key(None, Some("0000:03:00.0".into()), "vulkan", 1),
            "0000:03:00.0"
        );
        assert_eq!(device_key(None, None, "cpu", 0), "cpu:0");
    }

    /// Only `TRANSCRIBE_ERR_BACKEND` (8 in include/transcribe.h v0.6.0)
    /// marks a failure as the backend's, the one a CPU retry may cure.
    #[test]
    fn only_the_backend_status_marks_a_failure_as_the_backends() {
        assert_eq!(ERR_BACKEND, 8);
        assert!(failure(8, anyhow!("vk lost")).backend);
        // INVALID_ARG, FILE_NOT_FOUND, GGUF, OOM, SAMPLE_RATE, ABORTED.
        for status in [1, 3, 4, 7, 9, 13] {
            assert!(!failure(status, anyhow!("x")).backend, "{status}");
        }
        assert!(!Failure::from(anyhow!("no device")).backend);
    }

    #[test]
    fn the_style_is_asked_only_of_a_model_that_takes_one() {
        assert_eq!(transcript_style(Style::Clean, true), STYLE_CLEAN);
        assert_eq!(transcript_style(Style::Verbatim, true), STYLE_VERBATIM);
        assert_eq!(transcript_style(Style::Clean, false), STYLE_DEFAULT);
        assert_eq!(transcript_style(Style::Verbatim, false), STYLE_DEFAULT);
        assert_eq!(
            (
                STYLE_DEFAULT,
                STYLE_VERBATIM,
                STYLE_CLEAN,
                FEATURE_TRANSCRIPT_STYLE
            ),
            (0, 1, 2, 11)
        );
    }

    /// Our views of the structs added for languages have the sizes
    /// transcribe.cpp 0.6.0 reports for them on 64-bit targets (its
    /// `transcribe_abi_struct_size`, read from the v0.6.0 bundle), and the
    /// ids and role bit its headers give.
    #[cfg(target_pointer_width = "64")]
    #[test]
    fn the_language_structs_match_transcribe_cpp_0_6_0() {
        assert_eq!(
            [
                size_of::<Capabilities>(),
                size_of::<LangidInfo>(),
                size_of::<LangidSessionParams>(),
                size_of::<LangidParams>(),
                size_of::<LangidResult>(),
                size_of::<LangidCandidate>(),
            ],
            [56, 24, 16, 24, 16, 40]
        );
        assert_eq!(
            [
                ABI_CAPABILITIES,
                ABI_LANGID_INFO,
                ABI_LANGID_SESSION_PARAMS,
                ABI_LANGID_PARAMS,
                ABI_LANGID_RESULT,
                ABI_LANGID_CANDIDATE,
            ],
            [4, 19, 20, 21, 22, 23]
        );
        assert_eq!(ROLE_LANGID, 4);
    }

    #[test]
    fn device_types_unknown_to_this_view_are_never_taken_for_a_gpu() {
        for (raw, expected) in [
            (0, DeviceType::Cpu),
            (1, DeviceType::Gpu),
            (2, DeviceType::Igpu),
            (3, DeviceType::Accel),
            (4, DeviceType::Accel),
            (-1, DeviceType::Accel),
        ] {
            assert_eq!(device_type(raw), expected, "{raw}");
        }
    }

    #[test]
    fn a_device_that_cannot_be_read_is_skipped() {
        let device = |index: c_int| EngineDevice {
            id: format!("cpu:{index}"),
            index,
            name: "CPU".into(),
            description: String::new(),
            kind: "cpu".into(),
            device_type: DeviceType::Cpu,
            memory_total: 0,
        };
        let mut asked = Vec::new();
        let devices = list_devices(4, |index| {
            asked.push(index);
            match index {
                1 => Err(anyhow!("could not read a device: backend failure")),
                2 => Ok(None),
                _ => Ok(Some(device(index))),
            }
        });
        assert_eq!(asked, vec![0, 1, 2, 3]);
        assert_eq!(devices, vec![device(0), device(3)]);
    }

    /// A library without one of the functions is told by its path (its
    /// version isn't known yet), naming the function once: the loader's
    /// own words, which name it again, are left out (T9t.4).
    #[cfg(unix)]
    #[test]
    fn a_missing_function_names_the_library_file() {
        let this: Library = libloading::os::unix::Library::this().into();
        let path = Path::new("/bundle/libtranscribe.so");
        let Err(error) = Api::resolve(&this, path) else {
            panic!("this test program has transcribe.cpp's functions");
        };
        assert_eq!(
            format!("{error:#}"),
            "/bundle/libtranscribe.so has no function transcribe_version"
        );
    }

    /// Stands in for every function of a library in these tests: it is
    /// never called, only told apart from none.
    extern "C" fn never() {}

    extern "C" fn version() -> *const c_char {
        c"0.6.0".as_ptr()
    }

    /// Our size of each struct.
    fn ours(which: c_int) -> usize {
        REQUIRED
            .iter()
            .chain(&LANGUAGE_LAYOUTS)
            .chain(&LANGID_LAYOUTS)
            .find(|layout| layout.0 == which)
            .map_or(0, |layout| layout.2)
    }

    extern "C" fn sizes_as_ours(which: c_int) -> usize {
        ours(which)
    }

    /// A library whose `transcribe_langid_result` grew.
    extern "C" fn langid_result_grew(which: c_int) -> usize {
        if which == ABI_LANGID_RESULT {
            20
        } else {
            ours(which)
        }
    }

    /// A library whose `transcribe_run_params` grew.
    extern "C" fn run_params_grew(which: c_int) -> usize {
        if which == ABI_RUN_PARAMS {
            ours(which) + 8
        } else {
            ours(which)
        }
    }

    /// The functions of a library that has all but those `missing` says
    /// (by name), with `sizes` as its `transcribe_abi_struct_size`.
    fn api(missing: impl Fn(&str) -> bool, sizes: extern "C" fn(c_int) -> usize) -> Result<Api> {
        let lookup = |name: &[u8]| {
            let name = std::str::from_utf8(&name[..name.len() - 1]).unwrap();
            if missing(name) {
                bail!("/bundle/libtranscribe.so has no function {name}");
            }
            Ok(match name {
                "transcribe_version" => version as *mut c_void,
                "transcribe_abi_struct_size" => sizes as *mut c_void,
                _ => never as *mut c_void,
            })
        };
        Api::find(&lookup)
    }

    fn checked(api: Api) -> Result<Engine> {
        let mut engine = Engine {
            api,
            dir: "/bundle".into(),
        };
        engine.check().map(|()| engine)
    }

    /// A library whose `transcribe_capabilities` grew.
    extern "C" fn capabilities_grew(which: c_int) -> usize {
        if which == ABI_CAPABILITIES {
            ours(which) + 8
        } else {
            ours(which)
        }
    }

    /// T9t.5 (verify mxf1ani9): a `transcribe_capabilities` of another size
    /// leaves language hints out; identification stays.
    #[test]
    fn a_capabilities_struct_of_another_size_leaves_language_hints_out() {
        let engine = checked(api(|_| false, capabilities_grew).unwrap()).unwrap();
        let why = engine.api.languages.as_ref().err().unwrap();
        assert!(why.contains("struct transcribe_capabilities is"), "{why}");
        assert_eq!(engine.langid_unavailable(), None);
    }

    /// The functions of a library that has them all, the one named `skip`
    /// found at NULL.
    fn null_at(skip: &'static str) -> impl Fn(&[u8]) -> Result<*mut c_void> {
        move |name: &[u8]| {
            let name = std::str::from_utf8(&name[..name.len() - 1]).unwrap();
            Ok(match name {
                _ if name == skip => std::ptr::null_mut(),
                "transcribe_version" => version as *mut c_void,
                "transcribe_abi_struct_size" => sizes_as_ours as *mut c_void,
                _ => never as *mut c_void,
            })
        }
    }

    /// T9t.5 (verify mxf1ani9): a language function found at NULL leaves
    /// its part out; a needed one at NULL refuses the library.
    #[test]
    fn a_null_language_function_leaves_its_part_out_and_a_null_needed_one_refuses() {
        let engine = checked(Api::find(&null_at("transcribe_langid_run")).unwrap()).unwrap();
        assert_eq!(
            engine.langid_unavailable(),
            Some("the library's function transcribe_langid_run is NULL")
        );
        assert!(engine.api.languages.is_ok());
        let Err(error) = Api::find(&null_at("transcribe_run")) else {
            panic!("transcribe_run at NULL is refused");
        };
        assert_eq!(
            error.to_string(),
            "the library's function transcribe_run is NULL"
        );
    }

    /// T9s.1 (R3-001): a library without language identification, or
    /// without what a model can do with languages, still opens; only that
    /// part is left out, saying why. Any other function is needed.
    #[test]
    fn a_library_missing_a_language_function_still_opens_without_that_part() {
        let engine =
            checked(api(|name| name == "transcribe_langid_run", sizes_as_ours).unwrap()).unwrap();
        assert!(engine.api.languages.is_ok());
        assert_eq!(
            engine.langid_unavailable(),
            Some("/bundle/libtranscribe.so has no function transcribe_langid_run")
        );
        let engine =
            checked(api(|name| name == "transcribe_detected_language", sizes_as_ours).unwrap())
                .unwrap();
        assert_eq!(
            engine.api.languages.as_ref().err().map(String::as_str),
            Some("/bundle/libtranscribe.so has no function transcribe_detected_language")
        );
        assert_eq!(engine.langid_unavailable(), None);
        let Err(error) = api(|name| name == "transcribe_run", sizes_as_ours) else {
            panic!("transcribe_run is needed");
        };
        assert_eq!(
            error.to_string(),
            "/bundle/libtranscribe.so has no function transcribe_run"
        );
    }

    /// T9s.1 (R3-001): a language struct of another size leaves its part
    /// out; one dictation needs refuses the library.
    #[test]
    fn a_language_struct_of_another_size_leaves_its_part_out() {
        let engine = checked(api(|_| false, langid_result_grew).unwrap()).unwrap();
        assert!(engine.api.languages.is_ok());
        assert_eq!(
            engine.langid_unavailable(),
            Some(
                format!(
                    "transcribe.cpp 0.6.0 in /bundle does not match this build: \
                     struct transcribe_langid_result is 20 bytes there and {} here",
                    size_of::<LangidResult>()
                )
                .as_str()
            )
        );
        let all = checked(api(|_| false, sizes_as_ours).unwrap()).unwrap();
        assert!(all.api.languages.is_ok() && all.langid_unavailable().is_none());
        let Err(error) = checked(api(|_| false, run_params_grew).unwrap()) else {
            panic!("run params of another size are refused");
        };
        assert!(
            error
                .to_string()
                .contains("struct transcribe_run_params is"),
            "{error}"
        );
    }

    #[test]
    fn a_missing_bundle_is_refused() {
        let dir = std::env::temp_dir().join(format!("gss-ffi-missing-{}", std::process::id()));
        let error = Engine::open(&dir).err().expect("no bundle there");
        assert!(
            format!("{error:#}")
                .starts_with(&format!("no transcribe.cpp bundle at {}", dir.display())),
            "{error:#}"
        );
    }
}
