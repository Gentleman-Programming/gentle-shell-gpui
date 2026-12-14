//! Dictation settings: how the host turns speech into text for the desktop
//! composer and for the phone. The server owns them in
//! `<state>/dictation.json`; this machine's app reads and changes them over
//! the relay (`dictation` messages), so the phone and the desktop always use
//! the same engine, model and device.
//!
//! Saved form:
//! `{ "engine": "transcribe-cpp", "model": "cohere-transcribe-2-nano-q8",
//!    "device": {"kind": "auto"}, "unloadAfter": "5m", "language": null,
//!    "style": "verbatim" }`
//!
//! `device` is `{"kind": "auto"}` (a discrete GPU when there is one),
//! `{"kind": "gpu", "id": "<device id>"}` or `{"kind": "cpu", "threads": 4}`
//! (`threads` absent means the engine's default).
//!
//! Besides the settings, a client asks the server to act
//! ([`DictationRequest`]): load the model ahead of use, transcribe audio
//! (16 kHz mono PCM16 little-endian, base64; at most [`MAX_AUDIO_SAMPLES`]),
//! download or delete a model, cancel downloads, list the catalog or the
//! devices.

use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Map, Value, json};

/// The sample rate dictation audio is in.
pub const SAMPLE_RATE: usize = 16_000;

/// The most audio one transcription may carry: five minutes at 16 kHz.
pub const MAX_AUDIO_SAMPLES: usize = SAMPLE_RATE * 60 * 5;

/// The longest base64 text that holds [`MAX_AUDIO_SAMPLES`] PCM16 samples:
/// what a request carrying audio is sized by before any of it is read.
pub const MAX_AUDIO_BASE64: usize = (MAX_AUDIO_SAMPLES * 2).div_ceil(3) * 4;

/// The longest request id a client may send with a transcription.
const ID_LIMIT: usize = 256;

/// The engine that runs the model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Engine {
    /// transcribe.cpp: GGUF models on Vulkan, CUDA, Metal or the CPU.
    #[default]
    TranscribeCpp,
    /// Gentle Shell's own voice worker.
    GentleVoice,
}

/// Where the model runs.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Device {
    /// A discrete GPU when there is one, else any GPU, else the CPU.
    #[default]
    Auto,
    /// The GPU with this engine-given id.
    Gpu(String),
    /// The CPU, with at most this many threads (`None`: the engine's default).
    Cpu(Option<u16>),
}

/// How long a loaded model stays in memory after its last use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UnloadAfter {
    Never,
    Min2,
    #[default]
    Min5,
    Min10,
    Min15,
    Hour1,
}

/// Whether the text keeps what was said word for word or drops fillers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Style {
    #[default]
    Verbatim,
    /// Only where the model supports it.
    Clean,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DictationSettings {
    pub engine: Engine,
    /// A model id from the catalog; `None` until one is chosen.
    pub model: Option<String>,
    pub device: Device,
    pub unload_after: UnloadAfter,
    /// A language code such as `es` or `en-US`; `None` detects it.
    pub language: Option<String>,
    pub style: Style,
}

/// Whether the model is in memory.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum EngineState {
    #[default]
    Unloaded,
    Loading,
    Loaded,
    /// The last load or run failed, and why.
    Failed(String),
}

/// The download target that names the transcribe.cpp engine itself.
pub const ENGINE_TARGET: &str = "native";

/// A download under way: `target` is [`ENGINE_TARGET`] (the transcribe.cpp
/// engine) or a model id.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DownloadStatus {
    pub target: String,
    pub done: u64,
    pub total: u64,
}

/// Where the loaded model runs.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LoadedStatus {
    /// As the engine names it, such as `Vulkan1` or `CPU`.
    pub backend: String,
    /// The device, as people know it.
    pub device: String,
    /// Why it runs on the CPU instead of the GPU asked for.
    pub fallback: Option<String>,
}

/// A device the engine can run a model on.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DeviceStatus {
    /// What `Device::Gpu` keeps.
    pub id: String,
    /// The engine's name for it, such as `Vulkan0`.
    pub name: String,
    /// As people know it, such as `NVIDIA GeForce RTX 5060`.
    pub description: String,
    /// The vendor backend: `cpu`, `vulkan`, `metal`, `cuda`…
    pub kind: String,
    /// `cpu`, `gpu` (discrete), `igpu` or `accel`.
    pub device_type: String,
    /// Bytes, as the backend reports it (0: unknown).
    pub memory_total: u64,
}

/// What a server answers about dictation.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DictationStatus {
    pub settings: DictationSettings,
    pub state: EngineState,
    /// The catalog models downloaded whole.
    pub installed: Vec<String>,
    pub download: Option<DownloadStatus>,
    /// While loaded.
    pub loaded: Option<LoadedStatus>,
    /// As the last worker found them.
    pub devices: Vec<DeviceStatus>,
}

impl DictationStatus {
    /// `{"settings": {..}, "state": "failed", "error": "..", "installed": [..],
    /// "download": {..}|null, "loaded": {..}|null, "devices": [..]}`; `error`
    /// is null unless the state is `failed`.
    pub fn to_json(&self) -> Value {
        let (state, error) = match &self.state {
            EngineState::Unloaded => ("unloaded", None),
            EngineState::Loading => ("loading", None),
            EngineState::Loaded => ("loaded", None),
            EngineState::Failed(error) => ("failed", Some(error)),
        };
        let download = self.download.as_ref().map(|download| {
            json!({"target": download.target, "done": download.done, "total": download.total})
        });
        let loaded = self.loaded.as_ref().map(|loaded| {
            json!({"backend": loaded.backend, "device": loaded.device, "fallback": loaded.fallback})
        });
        let devices: Vec<Value> = self
            .devices
            .iter()
            .map(|device| {
                json!({
                    "id": device.id,
                    "name": device.name,
                    "description": device.description,
                    "kind": device.kind,
                    "type": device.device_type,
                    "memoryTotal": device.memory_total,
                })
            })
            .collect();
        json!({
            "settings": self.settings.to_json(),
            "state": state,
            "error": error,
            "installed": self.installed,
            "download": download,
            "loaded": loaded,
            "devices": devices,
        })
    }

    /// A status read back; fields a server from before them leaves out
    /// read as empty.
    pub fn parse(value: &Value) -> Option<Self> {
        let settings = value
            .get("settings")
            .filter(|settings| settings.is_object())?;
        let state = match value["state"].as_str()? {
            "unloaded" => EngineState::Unloaded,
            "loading" => EngineState::Loading,
            "loaded" => EngineState::Loaded,
            "failed" => EngineState::Failed(value["error"].as_str().unwrap_or_default().into()),
            _ => return None,
        };
        let text = |value: &Value, key: &str| value[key].as_str().unwrap_or_default().to_string();
        let number = |value: &Value, key: &str| value[key].as_u64().unwrap_or_default();
        let installed = value["installed"]
            .as_array()
            .map(|ids| ids.iter().filter_map(Value::as_str).map(String::from))
            .into_iter()
            .flatten()
            .collect();
        let download = value
            .get("download")
            .filter(|download| download.is_object())
            .map(|download| DownloadStatus {
                target: text(download, "target"),
                done: number(download, "done"),
                total: number(download, "total"),
            });
        let loaded = value
            .get("loaded")
            .filter(|loaded| loaded.is_object())
            .map(|loaded| LoadedStatus {
                backend: text(loaded, "backend"),
                device: text(loaded, "device"),
                fallback: loaded["fallback"].as_str().map(String::from),
            });
        let devices = value["devices"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|device| DeviceStatus {
                id: text(device, "id"),
                name: text(device, "name"),
                description: text(device, "description"),
                kind: text(device, "kind"),
                device_type: text(device, "type"),
                memory_total: number(device, "memoryTotal"),
            })
            .collect();
        Some(Self {
            settings: DictationSettings::from_saved(Some(settings)),
            state,
            installed,
            download,
            loaded,
            devices,
        })
    }
}

/// A model a server offers to download (`dictation_catalog`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CatalogEntry {
    pub id: String,
    pub label: String,
    pub bytes: u64,
    /// Word error rate on LibriSpeech test-clean, in hundredths of a
    /// percent (519 is 5.19 %).
    pub wer_centi: u32,
    /// ISO 639 codes.
    pub languages: Vec<String>,
    pub license: String,
}

impl CatalogEntry {
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "label": self.label,
            "bytes": self.bytes,
            "werCenti": self.wer_centi,
            "languages": self.languages,
            "license": self.license,
        })
    }

    pub fn parse(value: &Value) -> Option<Self> {
        let text = |key: &str| value[key].as_str().map(String::from);
        Some(Self {
            id: text("id")?,
            label: text("label")?,
            bytes: value["bytes"].as_u64()?,
            wer_centi: u32::try_from(value["werCenti"].as_u64()?).ok()?,
            languages: value["languages"]
                .as_array()?
                .iter()
                .map(|code| code.as_str().map(String::from))
                .collect::<Option<_>>()?,
            license: text("license")?,
        })
    }
}

/// A transcription's text (`dictation_text`): `id` as the request sent it,
/// how long the model took and how long the audio was.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DictationText {
    pub id: Option<String>,
    pub text: String,
    pub ms: u64,
    pub audio_ms: u64,
}

impl DictationText {
    pub fn to_json(&self) -> Value {
        json!({"id": self.id, "text": self.text, "ms": self.ms, "audioMs": self.audio_ms})
    }

    pub fn parse(value: &Value) -> Option<Self> {
        Some(Self {
            id: value["id"].as_str().map(String::from),
            text: value["text"].as_str()?.to_string(),
            ms: value["ms"].as_u64()?,
            audio_ms: value["audioMs"].as_u64()?,
        })
    }
}

/// The voice contract's closed codes (Gentle Shell's `voice_*`, and the
/// app's `gentle_core::voice::VoiceError`) that this machine's dictation
/// answers the phone with: a refused request's `code`, and the voice
/// status's `error`. Codes only: a reason in words stays on the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceCode {
    /// The request itself was malformed.
    InvalidRequest,
    /// Dictation can't take it now: busy, stopping, its turn didn't come in
    /// time, or its engine isn't there.
    VoiceUnavailable,
    /// No model is chosen, or the chosen one isn't downloaded.
    NotInstalled,
    /// The audio held no words.
    NoSpeech,
    /// The model couldn't be loaded or couldn't transcribe it.
    DecodeFailed,
}

impl VoiceCode {
    pub const ALL: [Self; 5] = [
        Self::InvalidRequest,
        Self::VoiceUnavailable,
        Self::NotInstalled,
        Self::NoSpeech,
        Self::DecodeFailed,
    ];

    /// The wire code.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InvalidRequest => "invalid_request",
            Self::VoiceUnavailable => "voice_unavailable",
            Self::NotInstalled => "not_installed",
            Self::NoSpeech => "no_speech",
            Self::DecodeFailed => "decode_failed",
        }
    }
}

/// Why dictation as `status` stands can't transcribe before anything runs:
/// an engine that isn't there yet, or no model chosen or downloaded.
/// `None` when it can.
pub fn unready(status: &DictationStatus) -> Option<VoiceCode> {
    let settings = &status.settings;
    if settings.engine != Engine::TranscribeCpp {
        return Some(VoiceCode::VoiceUnavailable);
    }
    let installed = settings
        .model
        .as_ref()
        .is_some_and(|model| status.installed.contains(model));
    (!installed).then_some(VoiceCode::NotInstalled)
}

/// The voice contract's status as the phone reads it:
/// `{installed, installing, download: {done_bytes, total_bytes}|null,
/// error}`. `installed` when the chosen model is downloaded for an engine
/// that is there; `installing` while that model downloads, with its bytes;
/// `error` a code, never a reason: the engine that isn't there, or a
/// load or run that failed while the model is there. Recording and
/// transcribing are the phone's own.
pub fn voice_status(status: &DictationStatus) -> Value {
    let unready = unready(status);
    let chosen = status.settings.model.as_deref();
    let download = status
        .download
        .as_ref()
        .filter(|download| {
            unready == Some(VoiceCode::NotInstalled) && Some(download.target.as_str()) == chosen
        })
        .map(|download| json!({"done_bytes": download.done, "total_bytes": download.total}));
    let error = match (unready, &status.state) {
        (Some(VoiceCode::VoiceUnavailable), _) => Some(VoiceCode::VoiceUnavailable),
        (None, EngineState::Failed(_)) => Some(VoiceCode::DecodeFailed),
        _ => None,
    };
    json!({
        "installed": unready.is_none(),
        "installing": download.is_some(),
        "download": download,
        "error": error.map(VoiceCode::as_str),
    })
}

/// What a client asks of a server's dictation, read from a `dictation`
/// message.
#[derive(Debug, Clone)]
pub enum DictationRequest {
    /// How it stands.
    Status,
    /// Change the settings it carries (an object; fields left out keep
    /// their value).
    Change(Value),
    /// Load the model now, in the background (recording starts).
    Preload,
    /// Unload the model now.
    Unload,
    /// The text spoken in `pcm` (16 kHz mono, -1.0 to 1.0), in `language`
    /// or the setting's.
    Transcribe {
        id: Option<String>,
        pcm: Vec<f32>,
        language: Option<String>,
    },
    /// Download the model with this id (and the engine, when missing).
    Download(String),
    /// Delete the downloaded model with this id.
    Delete(String),
    /// Stop the download under way and drop those waiting.
    Cancel,
    /// The models offered.
    Catalog,
    /// List the devices again.
    Devices,
}

impl DictationRequest {
    /// A `dictation` message: no `action` asks how it stands, or with
    /// `settings` changes them; otherwise `action` says what to do.
    pub fn parse(message: &Value) -> Result<Self, String> {
        let action = match message.get("action").filter(|action| !action.is_null()) {
            None => {
                return match message.get("settings").filter(|change| !change.is_null()) {
                    None => Ok(Self::Status),
                    Some(change) if change.is_object() => Ok(Self::Change(change.clone())),
                    Some(_) => Err("settings must be an object".into()),
                };
            }
            Some(action) => action.as_str().ok_or("action must be text")?,
        };
        let model_id = || {
            model(message.get("model").unwrap_or(&Value::Null))?.ok_or_else(|| {
                "model must be 1 to 96 lowercase letters, digits, dots, dashes or underscores"
                    .to_string()
            })
        };
        Ok(match action {
            "preload" => Self::Preload,
            "unload" => Self::Unload,
            "cancel" => Self::Cancel,
            "catalog" => Self::Catalog,
            "devices" => Self::Devices,
            "download" => Self::Download(model_id()?),
            "delete" => Self::Delete(model_id()?),
            "transcribe" => {
                let id = match message.get("id").filter(|id| !id.is_null()) {
                    None => None,
                    Some(id) => Some(
                        id.as_str()
                            .filter(|id| !id.is_empty() && id.len() <= ID_LIMIT)
                            .ok_or(format!("id must be text of 1 to {ID_LIMIT} bytes"))?
                            .to_string(),
                    ),
                };
                let audio = message["audio"]
                    .as_str()
                    .ok_or("audio must be base64 text")?;
                let language = language(message.get("language").unwrap_or(&Value::Null))?;
                Self::Transcribe {
                    id,
                    pcm: decode_pcm16(audio)?,
                    language,
                }
            }
            other => return Err(format!("unknown dictation action {other:?}")),
        })
    }

    /// The `action` it was sent as (`status` and `change` without one).
    pub fn action(&self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::Change(_) => "change",
            Self::Preload => "preload",
            Self::Unload => "unload",
            Self::Transcribe { .. } => "transcribe",
            Self::Download(_) => "download",
            Self::Delete(_) => "delete",
            Self::Cancel => "cancel",
            Self::Catalog => "catalog",
            Self::Devices => "devices",
        }
    }
}

/// 16-bit little-endian samples, as base64 (what `transcribe` carries).
pub fn encode_pcm16(samples: &[i16]) -> String {
    let bytes: Vec<u8> = samples
        .iter()
        .flat_map(|sample| sample.to_le_bytes())
        .collect();
    STANDARD.encode(bytes)
}

/// `audio` (base64 of 16 kHz mono PCM16 little-endian) as samples from
/// -1.0 to 1.0. Longer than [`MAX_AUDIO_SAMPLES`] is refused by its
/// length, before any of it is decoded.
pub fn decode_pcm16(audio: &str) -> Result<Vec<f32>, String> {
    let too_long = || {
        format!(
            "audio must be at most {} minutes ({MAX_AUDIO_SAMPLES} samples at 16 kHz)",
            MAX_AUDIO_SAMPLES / SAMPLE_RATE / 60
        )
    };
    if audio.len() > MAX_AUDIO_BASE64 {
        return Err(too_long());
    }
    let bytes = STANDARD
        .decode(audio)
        .map_err(|_| "audio must be base64 text".to_string())?;
    if bytes.is_empty() {
        return Err("no audio to transcribe".into());
    }
    if bytes.len() % 2 != 0 {
        return Err("audio must be 16-bit samples: an even number of bytes".into());
    }
    if bytes.len() / 2 > MAX_AUDIO_SAMPLES {
        return Err(too_long());
    }
    Ok(bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&sample| f32::from(i16::from_le_bytes(sample)) / 32_768.0)
        .collect())
}

/// The most CPU threads a setting may ask for.
pub const MAX_THREADS: u16 = 256;

impl UnloadAfter {
    pub const ALL: [UnloadAfter; 6] = [
        UnloadAfter::Never,
        UnloadAfter::Min2,
        UnloadAfter::Min5,
        UnloadAfter::Min10,
        UnloadAfter::Min15,
        UnloadAfter::Hour1,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            UnloadAfter::Never => "never",
            UnloadAfter::Min2 => "2m",
            UnloadAfter::Min5 => "5m",
            UnloadAfter::Min10 => "10m",
            UnloadAfter::Min15 => "15m",
            UnloadAfter::Hour1 => "1h",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|after| after.as_str() == text)
    }

    /// How long an idle model stays loaded; `None` means for ever.
    pub fn duration(self) -> Option<Duration> {
        let minutes = match self {
            UnloadAfter::Never => return None,
            UnloadAfter::Min2 => 2,
            UnloadAfter::Min5 => 5,
            UnloadAfter::Min10 => 10,
            UnloadAfter::Min15 => 15,
            UnloadAfter::Hour1 => 60,
        };
        Some(Duration::from_secs(minutes * 60))
    }

    /// Whether a model idle for `idle` should be unloaded now.
    pub fn due(self, idle: Duration) -> bool {
        self.duration().is_some_and(|limit| idle >= limit)
    }
}

impl Engine {
    pub fn as_str(self) -> &'static str {
        match self {
            Engine::TranscribeCpp => "transcribe-cpp",
            Engine::GentleVoice => "gentle-voice",
        }
    }
}

impl Style {
    pub fn as_str(self) -> &'static str {
        match self {
            Style::Verbatim => "verbatim",
            Style::Clean => "clean",
        }
    }
}

fn engine(value: &Value) -> Result<Engine, String> {
    match value.as_str() {
        Some("transcribe-cpp") => Ok(Engine::TranscribeCpp),
        Some("gentle-voice") => Ok(Engine::GentleVoice),
        _ => Err("engine must be transcribe-cpp or gentle-voice".into()),
    }
}

/// A model id also names its files, so it can never climb out of the
/// models folder.
fn model(value: &Value) -> Result<Option<String>, String> {
    if value.is_null() {
        return Ok(None);
    }
    value
        .as_str()
        .filter(|id| {
            (1..=96).contains(&id.len())
                && !id.starts_with('.')
                && id.bytes().all(|byte| {
                    byte.is_ascii_lowercase()
                        || byte.is_ascii_digit()
                        || matches!(byte, b'.' | b'-' | b'_')
                })
        })
        .map(|id| Some(id.to_string()))
        .ok_or_else(|| {
            "model must be 1 to 96 lowercase letters, digits, dots, dashes or underscores".into()
        })
}

fn device(value: &Value) -> Result<Device, String> {
    let kind = value.get("kind").and_then(Value::as_str);
    match kind {
        Some("auto") => Ok(Device::Auto),
        Some("gpu") => value
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| {
                (1..=128).contains(&id.chars().count()) && id.chars().all(|c| c.is_ascii_graphic())
            })
            .map(|id| Device::Gpu(id.to_string()))
            .ok_or_else(|| "a gpu device needs an id of 1 to 128 visible characters".into()),
        Some("cpu") => match value.get("threads").filter(|threads| !threads.is_null()) {
            None => Ok(Device::Cpu(None)),
            Some(threads) => threads
                .as_u64()
                .and_then(|threads| u16::try_from(threads).ok())
                .filter(|threads| (1..=MAX_THREADS).contains(threads))
                .map(|threads| Device::Cpu(Some(threads)))
                .ok_or_else(|| format!("threads must be a number from 1 to {MAX_THREADS}")),
        },
        _ => Err("device kind must be auto, gpu or cpu".into()),
    }
}

fn unload_after(value: &Value) -> Result<UnloadAfter, String> {
    value
        .as_str()
        .and_then(UnloadAfter::parse)
        .ok_or_else(|| "unloadAfter must be never, 2m, 5m, 10m, 15m or 1h".into())
}

/// A language code: two or three letters, then optional `-` subtags of two
/// to eight letters or digits (`es`, `en-US`, `zh-Hant`).
fn language(value: &Value) -> Result<Option<String>, String> {
    if value.is_null() {
        return Ok(None);
    }
    let valid = |code: &str| {
        let mut parts = code.split('-');
        let primary = parts.next().unwrap_or_default();
        (2..=3).contains(&primary.len())
            && primary.bytes().all(|byte| byte.is_ascii_alphabetic())
            && parts.all(|part| {
                (2..=8).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_alphanumeric())
            })
    };
    value
        .as_str()
        .filter(|code| valid(code))
        .map(|code| Some(code.to_string()))
        .ok_or_else(|| "language must be a code such as es or en-US".into())
}

fn style(value: &Value) -> Result<Style, String> {
    match value.as_str() {
        Some("verbatim") => Ok(Style::Verbatim),
        Some("clean") => Ok(Style::Clean),
        _ => Err("style must be verbatim or clean".into()),
    }
}

/// Apply every field `object` carries to `settings`, each through `read`,
/// which decides what an invalid field does.
fn apply(
    settings: &mut DictationSettings,
    object: &Map<String, Value>,
    mut read: impl FnMut(&mut DictationSettings, &str, &Value) -> Result<(), String>,
) -> Result<(), String> {
    for key in [
        "engine",
        "model",
        "device",
        "unloadAfter",
        "language",
        "style",
    ] {
        if let Some(value) = object.get(key) {
            read(settings, key, value)?;
        }
    }
    Ok(())
}

fn set(settings: &mut DictationSettings, key: &str, value: &Value) -> Result<(), String> {
    match key {
        "engine" => settings.engine = engine(value)?,
        "model" => settings.model = model(value)?,
        "device" => settings.device = device(value)?,
        "unloadAfter" => settings.unload_after = unload_after(value)?,
        "language" => settings.language = language(value)?,
        "style" => settings.style = style(value)?,
        _ => {}
    }
    Ok(())
}

impl DictationSettings {
    /// Read the saved settings. Absent or damaged fields take their
    /// default, so a hand-edited file never stops dictation altogether.
    pub fn from_saved(value: Option<&Value>) -> Self {
        let mut settings = Self::default();
        if let Some(object) = value.and_then(Value::as_object) {
            // A damaged field leaves its default in place.
            let _ = apply(&mut settings, object, |settings, key, value| {
                let _ = set(settings, key, value);
                Ok(())
            });
        }
        settings
    }

    /// Read settings a client sent: every field must be valid, and fields
    /// left out keep their value in `current`.
    pub fn merged(current: &Self, change: &Value) -> Result<Self, String> {
        let object = change
            .as_object()
            .ok_or("dictation settings must be an object")?;
        let mut settings = current.clone();
        apply(&mut settings, object, set)?;
        Ok(settings)
    }

    pub fn to_json(&self) -> Value {
        let device = match &self.device {
            Device::Auto => json!({"kind": "auto"}),
            Device::Gpu(id) => json!({"kind": "gpu", "id": id}),
            Device::Cpu(None) => json!({"kind": "cpu"}),
            Device::Cpu(Some(threads)) => json!({"kind": "cpu", "threads": threads}),
        };
        json!({
            "engine": self.engine.as_str(),
            "model": self.model,
            "device": device,
            "unloadAfter": self.unload_after.as_str(),
            "language": self.language,
            "style": self.style.as_str(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn full() -> Value {
        json!({
            "engine": "gentle-voice",
            "model": "parakeet-tdt-0.6b-v3-q8",
            "device": {"kind": "cpu", "threads": 6},
            "unloadAfter": "1h",
            "language": "es",
            "style": "clean",
        })
    }

    #[test]
    fn absent_settings_take_the_defaults() {
        let settings = DictationSettings::from_saved(None);
        assert_eq!(settings, DictationSettings::default());
        assert_eq!(settings.engine, Engine::TranscribeCpp);
        assert_eq!(settings.model, None);
        assert_eq!(settings.device, Device::Auto);
        assert_eq!(settings.unload_after, UnloadAfter::Min5);
        assert_eq!(settings.language, None);
        assert_eq!(settings.style, Style::Verbatim);
    }

    #[test]
    fn saved_settings_round_trip() {
        let settings = DictationSettings::from_saved(Some(&full()));
        assert_eq!(
            settings,
            DictationSettings {
                engine: Engine::GentleVoice,
                model: Some("parakeet-tdt-0.6b-v3-q8".into()),
                device: Device::Cpu(Some(6)),
                unload_after: UnloadAfter::Hour1,
                language: Some("es".into()),
                style: Style::Clean,
            }
        );
        assert_eq!(settings.to_json(), full());
        let gpu = DictationSettings {
            device: Device::Gpu("vulkan:0:8086".into()),
            ..DictationSettings::default()
        };
        assert_eq!(DictationSettings::from_saved(Some(&gpu.to_json())), gpu);
        let auto = DictationSettings::default().to_json();
        assert_eq!(auto["device"], json!({"kind": "auto"}));
        assert_eq!(auto["model"], Value::Null);
        assert_eq!(auto["language"], Value::Null);
        let cpu_default = DictationSettings {
            device: Device::Cpu(None),
            ..DictationSettings::default()
        };
        assert_eq!(cpu_default.to_json()["device"], json!({"kind": "cpu"}));
    }

    #[test]
    fn a_damaged_saved_field_takes_its_default_and_keeps_the_rest() {
        let mut saved = full();
        saved["engine"] = json!("whisper");
        saved["model"] = json!("../../etc/passwd");
        saved["device"] = json!({"kind": "cpu", "threads": 0});
        saved["unloadAfter"] = json!("3m");
        saved["language"] = json!("spanish please");
        let settings = DictationSettings::from_saved(Some(&saved));
        assert_eq!(settings.engine, Engine::TranscribeCpp);
        assert_eq!(settings.model, None);
        assert_eq!(settings.device, Device::Auto);
        assert_eq!(settings.unload_after, UnloadAfter::Min5);
        assert_eq!(settings.language, None);
        assert_eq!(settings.style, Style::Clean);
        assert_eq!(
            DictationSettings::from_saved(Some(&json!("not an object"))),
            DictationSettings::default()
        );
    }

    /// S16: preferred languages are gone, but a `dictation.json` written
    /// while they existed (or an older app's change) still carries
    /// `preferredLanguages`: it reads with every other setting kept, and
    /// what is written back no longer has it.
    #[test]
    fn settings_still_carrying_preferred_languages_read_and_keep_the_rest() {
        let mut saved = full();
        saved["language"] = Value::Null;
        saved["preferredLanguages"] = json!(["en", "es"]);
        let settings = DictationSettings::from_saved(Some(&saved));
        let mut kept = full();
        kept["language"] = Value::Null;
        assert_eq!(settings, DictationSettings::from_saved(Some(&kept)));
        assert_eq!(settings.model.as_deref(), Some("parakeet-tdt-0.6b-v3-q8"));
        assert_eq!(settings.language, None);
        assert_eq!(settings.style, Style::Clean);
        assert_eq!(settings.to_json(), kept);
        let changed = DictationSettings::merged(
            &settings,
            &json!({"preferredLanguages": ["en", "es"], "unloadAfter": "never"}),
        )
        .unwrap();
        assert_eq!(changed.unload_after, UnloadAfter::Never);
        assert_eq!(changed.to_json().get("preferredLanguages"), None);
        assert_eq!(
            DictationSettings::merged(&settings, &json!({"preferredLanguages": ["en"]})),
            Ok(settings)
        );
    }

    #[test]
    fn a_change_keeps_the_fields_it_leaves_out() {
        let current = DictationSettings::from_saved(Some(&full()));
        let changed =
            DictationSettings::merged(&current, &json!({"unloadAfter": "never", "language": null}))
                .unwrap();
        assert_eq!(changed.unload_after, UnloadAfter::Never);
        assert_eq!(changed.language, None);
        assert_eq!(changed.engine, Engine::GentleVoice);
        assert_eq!(changed.device, Device::Cpu(Some(6)));
        assert_eq!(changed.model.as_deref(), Some("parakeet-tdt-0.6b-v3-q8"));
        let gpu = DictationSettings::merged(
            &current,
            &json!({"device": {"kind": "gpu", "id": "cuda:0"}, "model": null}),
        )
        .unwrap();
        assert_eq!(gpu.device, Device::Gpu("cuda:0".into()));
        assert_eq!(gpu.model, None);
    }

    #[test]
    fn an_invalid_change_is_refused_with_its_reason() {
        let current = DictationSettings::default();
        for (change, reason) in [
            (json!("x"), "dictation settings must be an object"),
            (
                json!({"engine": "whisper"}),
                "engine must be transcribe-cpp or gentle-voice",
            ),
            (
                json!({"model": "../evil"}),
                "model must be 1 to 96 lowercase letters, digits, dots, dashes or underscores",
            ),
            (
                json!({"model": ""}),
                "model must be 1 to 96 lowercase letters, digits, dots, dashes or underscores",
            ),
            (
                json!({"device": {"kind": "tpu"}}),
                "device kind must be auto, gpu or cpu",
            ),
            (
                json!({"device": {"kind": "gpu"}}),
                "a gpu device needs an id of 1 to 128 visible characters",
            ),
            (
                json!({"device": {"kind": "cpu", "threads": 0}}),
                "threads must be a number from 1 to 256",
            ),
            (
                json!({"device": {"kind": "cpu", "threads": 257}}),
                "threads must be a number from 1 to 256",
            ),
            (
                json!({"unloadAfter": "3m"}),
                "unloadAfter must be never, 2m, 5m, 10m, 15m or 1h",
            ),
            (
                json!({"language": "spanish please"}),
                "language must be a code such as es or en-US",
            ),
            (
                json!({"style": "pretty"}),
                "style must be verbatim or clean",
            ),
        ] {
            assert_eq!(
                DictationSettings::merged(&current, &change),
                Err(reason.to_string()),
                "{change}"
            );
        }
    }

    #[test]
    fn a_status_round_trips_with_each_state() {
        for state in [
            EngineState::Unloaded,
            EngineState::Loading,
            EngineState::Loaded,
            EngineState::Failed("the GPU ran out of memory".into()),
        ] {
            let status = DictationStatus {
                settings: DictationSettings::from_saved(Some(&full())),
                state,
                ..DictationStatus::default()
            };
            assert_eq!(DictationStatus::parse(&status.to_json()), Some(status));
        }
        let loaded = DictationStatus {
            state: EngineState::Loaded,
            ..DictationStatus::default()
        };
        assert_eq!(
            loaded.to_json(),
            json!({
                "settings": DictationSettings::default().to_json(), "state": "loaded",
                "error": null, "installed": [], "download": null, "loaded": null,
                "devices": [],
            })
        );
        assert_eq!(
            DictationStatus::parse(&json!({"settings": {}, "state": "asleep"})),
            None
        );
        assert_eq!(DictationStatus::parse(&json!({"state": "loaded"})), None);
    }

    fn full_status() -> DictationStatus {
        DictationStatus {
            settings: DictationSettings::from_saved(Some(&full())),
            state: EngineState::Loaded,
            installed: vec!["whisper-base-q5_k_m".into()],
            download: Some(DownloadStatus {
                target: "native".into(),
                done: 10,
                total: 20,
            }),
            loaded: Some(LoadedStatus {
                backend: "CPU".into(),
                device: "Ryzen 7".into(),
                fallback: Some("the GPU backend failed".into()),
            }),
            devices: vec![DeviceStatus {
                id: "8f1c".into(),
                name: "Vulkan0".into(),
                description: "NVIDIA GeForce RTX 5060".into(),
                kind: "vulkan".into(),
                device_type: "gpu".into(),
                memory_total: 8 << 30,
            }],
        }
    }

    #[test]
    fn a_status_carries_installed_models_download_loaded_model_and_devices() {
        let status = full_status();
        let value = status.to_json();
        assert_eq!(
            value,
            json!({
                "settings": full(),
                "state": "loaded",
                "error": null,
                "installed": ["whisper-base-q5_k_m"],
                "download": {"target": "native", "done": 10, "total": 20},
                "loaded": {"backend": "CPU", "device": "Ryzen 7", "fallback": "the GPU backend failed"},
                "devices": [{
                    "id": "8f1c", "name": "Vulkan0", "description": "NVIDIA GeForce RTX 5060",
                    "kind": "vulkan", "type": "gpu", "memoryTotal": 8u64 << 30,
                }],
            })
        );
        assert_eq!(DictationStatus::parse(&value), Some(status));
        // Nothing loaded or downloading: nulls and empty lists.
        let idle = DictationStatus::default().to_json();
        assert_eq!(idle["installed"], json!([]));
        assert_eq!(idle["download"], Value::Null);
        assert_eq!(idle["loaded"], Value::Null);
        assert_eq!(idle["devices"], json!([]));
        // A server from before these fields still reads.
        assert_eq!(
            DictationStatus::parse(&json!({"settings": {}, "state": "unloaded"})),
            Some(DictationStatus::default())
        );
    }

    #[test]
    fn a_catalog_entry_and_a_transcript_round_trip() {
        let entry = CatalogEntry {
            id: "whisper-base-q5_k_m".into(),
            label: "Whisper base (Q5_K_M)".into(),
            bytes: 63_786_048,
            wer_centi: 519,
            languages: vec!["en".into(), "es".into()],
            license: "apache-2.0".into(),
        };
        assert_eq!(
            entry.to_json(),
            json!({"id": "whisper-base-q5_k_m", "label": "Whisper base (Q5_K_M)",
                "bytes": 63_786_048, "werCenti": 519, "languages": ["en", "es"],
                "license": "apache-2.0"})
        );
        assert_eq!(CatalogEntry::parse(&entry.to_json()), Some(entry));
        let text = DictationText {
            id: Some("t1".into()),
            text: "hola".into(),
            ms: 80,
            audio_ms: 1500,
        };
        assert_eq!(
            text.to_json(),
            json!({"id": "t1", "text": "hola", "ms": 80, "audioMs": 1500})
        );
        assert_eq!(DictationText::parse(&text.to_json()), Some(text));
        let anonymous = DictationText {
            id: None,
            text: String::new(),
            ms: 1,
            audio_ms: 2,
        };
        assert_eq!(anonymous.to_json()["id"], Value::Null);
        assert_eq!(DictationText::parse(&anonymous.to_json()), Some(anonymous));
    }

    fn request(message: Value) -> Result<DictationRequest, String> {
        DictationRequest::parse(&message)
    }

    #[test]
    fn each_dictation_action_is_read() {
        assert!(matches!(
            request(json!({"type": "dictation"})),
            Ok(DictationRequest::Status)
        ));
        assert!(matches!(
            request(json!({"type": "dictation", "settings": {"style": "clean"}})),
            Ok(DictationRequest::Change(change)) if change == json!({"style": "clean"})
        ));
        for (action, expected) in [
            ("preload", "preload"),
            ("unload", "unload"),
            ("cancel", "cancel"),
            ("catalog", "catalog"),
            ("devices", "devices"),
        ] {
            let parsed = request(json!({"type": "dictation", "action": action})).unwrap();
            assert_eq!(parsed.action(), expected);
        }
        assert!(matches!(
            request(json!({"type": "dictation", "action": "download", "model": "whisper-base-q5_k_m"})),
            Ok(DictationRequest::Download(model)) if model == "whisper-base-q5_k_m"
        ));
        assert!(matches!(
            request(json!({"type": "dictation", "action": "delete", "model": "whisper-base-q5_k_m"})),
            Ok(DictationRequest::Delete(model)) if model == "whisper-base-q5_k_m"
        ));
        let audio = encode_pcm16(&[0, i16::MAX, i16::MIN, 16_384]);
        let Ok(DictationRequest::Transcribe { id, pcm, language }) = request(
            json!({"type": "dictation", "action": "transcribe", "id": "t1", "audio": audio, "language": "es"}),
        ) else {
            panic!("a transcription");
        };
        assert_eq!(id.as_deref(), Some("t1"));
        assert_eq!(language.as_deref(), Some("es"));
        assert_eq!(pcm, vec![0.0, 32_767.0 / 32_768.0, -1.0, 0.5]);
        let Ok(DictationRequest::Transcribe { id, language, .. }) = request(
            json!({"type": "dictation", "action": "transcribe", "audio": encode_pcm16(&[1]), "language": null}),
        ) else {
            panic!("a transcription");
        };
        assert_eq!((id, language), (None, None));
    }

    #[test]
    fn a_dictation_request_it_cannot_act_on_is_refused_with_why() {
        let model_rule =
            "model must be 1 to 96 lowercase letters, digits, dots, dashes or underscores";
        for (message, reason) in [
            (json!({"action": 3}), "action must be text".to_string()),
            (
                json!({"action": "dance"}),
                "unknown dictation action \"dance\"".to_string(),
            ),
            (
                json!({"settings": "5m"}),
                "settings must be an object".to_string(),
            ),
            (json!({"action": "download"}), model_rule.to_string()),
            (
                json!({"action": "delete", "model": "../x"}),
                model_rule.to_string(),
            ),
            (
                json!({"action": "transcribe"}),
                "audio must be base64 text".to_string(),
            ),
            (
                json!({"action": "transcribe", "audio": "not base64!"}),
                "audio must be base64 text".to_string(),
            ),
            (
                json!({"action": "transcribe", "audio": ""}),
                "no audio to transcribe".to_string(),
            ),
            // Three bytes: one sample and a half.
            (
                json!({"action": "transcribe", "audio": "AAEC"}),
                "audio must be 16-bit samples: an even number of bytes".to_string(),
            ),
            (
                json!({"action": "transcribe", "audio": encode_pcm16(&[1]), "language": "spanish"}),
                "language must be a code such as es or en-US".to_string(),
            ),
            (
                json!({"action": "transcribe", "audio": encode_pcm16(&[1]), "id": ""}),
                "id must be text of 1 to 256 bytes".to_string(),
            ),
        ] {
            assert_eq!(request(message.clone()).err(), Some(reason), "{message}");
        }
    }

    /// More than five minutes is refused by its length alone, before any
    /// of it is decoded: text that isn't even base64 gets the same answer.
    #[test]
    fn audio_over_five_minutes_is_refused_before_decoding() {
        let too_long = "at most 5 minutes";
        let longest = MAX_AUDIO_SAMPLES * 2 / 3 * 4;
        assert_eq!(MAX_AUDIO_SAMPLES, 4_800_000);
        let junk = "!".repeat(longest + 4);
        let reason = decode_pcm16(&junk).unwrap_err();
        assert!(reason.contains(too_long), "{reason}");
        assert_eq!(
            reason,
            "audio must be at most 5 minutes (4800000 samples at 16 kHz)"
        );
        // Exactly five minutes is let in.
        let five = encode_pcm16(&vec![0; MAX_AUDIO_SAMPLES]);
        assert_eq!(five.len(), longest);
        assert_eq!(decode_pcm16(&five).unwrap().len(), MAX_AUDIO_SAMPLES);
        let more = encode_pcm16(&vec![0; MAX_AUDIO_SAMPLES + 1]);
        assert!(decode_pcm16(&more).unwrap_err().contains(too_long));
    }

    #[test]
    fn unload_after_matches_its_names_and_durations() {
        let names: Vec<_> = UnloadAfter::ALL
            .iter()
            .map(|after| after.as_str())
            .collect();
        assert_eq!(names, ["never", "2m", "5m", "10m", "15m", "1h"]);
        for after in UnloadAfter::ALL {
            assert_eq!(UnloadAfter::parse(after.as_str()), Some(after));
        }
        assert_eq!(UnloadAfter::parse("1m"), None);
        assert_eq!(UnloadAfter::Never.duration(), None);
        assert_eq!(UnloadAfter::Min2.duration(), Some(Duration::from_secs(120)));
        assert_eq!(
            UnloadAfter::Hour1.duration(),
            Some(Duration::from_secs(3600))
        );
    }

    #[test]
    fn an_idle_model_is_unloaded_once_its_time_is_up_and_never_when_kept() {
        let five = Duration::from_secs(300);
        assert!(!UnloadAfter::Min5.due(five - Duration::from_millis(1)));
        assert!(UnloadAfter::Min5.due(five));
        assert!(!UnloadAfter::Never.due(Duration::from_secs(365 * 24 * 3600)));
    }

    /// A status, a catalog entry and a transcript from a newer (or older)
    /// server, with fields this build doesn't know, still read; what it
    /// knows is kept.
    #[test]
    fn replies_with_fields_unknown_to_this_build_still_read() {
        let mut status = full_status().to_json();
        status["coming"] = json!({"later": true});
        status["settings"]["vocabulary"] = json!(["GPUI"]);
        status["loaded"]["vram"] = json!(1);
        status["capabilities"] = json!({"languageHint": true, "languageId": true});
        status["langid"] = json!({"installed": true});
        status["devices"][0]["driver"] = json!("595.0");
        assert_eq!(DictationStatus::parse(&status), Some(full_status()));
        let entry = json!({"id": "m", "label": "M", "bytes": 1, "werCenti": 2,
            "languages": ["en"], "license": "mit", "languageHint": true,
            "languageId": true, "translate": true});
        assert_eq!(CatalogEntry::parse(&entry).unwrap().id, "m");
        let text = json!({"id": "t", "text": "hola", "ms": 1, "audioMs": 2,
            "language": "es", "confidence": 0.9});
        assert_eq!(
            DictationText::parse(&text),
            Some(DictationText {
                id: Some("t".into()),
                text: "hola".into(),
                ms: 1,
                audio_ms: 2,
            })
        );
    }

    /// A status with `settings` (over the defaults), `installed` and
    /// `download`.
    fn standing(
        settings: Value,
        installed: &[&str],
        download: Option<DownloadStatus>,
    ) -> DictationStatus {
        DictationStatus {
            settings: DictationSettings::merged(&DictationSettings::default(), &settings).unwrap(),
            installed: installed.iter().map(|id| id.to_string()).collect(),
            download,
            ..DictationStatus::default()
        }
    }

    #[test]
    fn the_voice_codes_are_the_contract_s_wire_names() {
        let names: Vec<&str> = VoiceCode::ALL.iter().map(|code| code.as_str()).collect();
        assert_eq!(
            names,
            [
                "invalid_request",
                "voice_unavailable",
                "not_installed",
                "no_speech",
                "decode_failed",
            ]
        );
    }

    #[test]
    fn dictation_is_unready_without_its_engine_or_its_model_downloaded() {
        let model = "whisper-base-q5_k_m";
        assert_eq!(
            unready(&standing(json!({"model": model}), &[model], None)),
            None
        );
        assert_eq!(
            unready(&standing(json!({}), &[model], None)),
            Some(VoiceCode::NotInstalled),
            "no model chosen"
        );
        assert_eq!(
            unready(&standing(
                json!({"model": "whisper-small-q5_k_m"}),
                &[model],
                None
            )),
            Some(VoiceCode::NotInstalled),
            "the chosen one isn't downloaded"
        );
        assert_eq!(
            unready(&standing(
                json!({"engine": "gentle-voice", "model": model}),
                &[model],
                None
            )),
            Some(VoiceCode::VoiceUnavailable),
            "an engine that isn't there yet"
        );
    }

    #[test]
    fn the_voice_status_speaks_the_contract_s_shape() {
        let model = "whisper-base-q5_k_m";
        assert_eq!(
            voice_status(&standing(json!({"model": model}), &[model], None)),
            json!({"installed": true, "installing": false, "download": null, "error": null})
        );
        assert_eq!(
            voice_status(&standing(json!({}), &[model], None)),
            json!({"installed": false, "installing": false, "download": null, "error": null})
        );
        // The chosen model downloading: its bytes; another download (the
        // engine, another model) isn't the model installing.
        let downloading = |target: &str| {
            Some(DownloadStatus {
                target: target.into(),
                done: 100,
                total: 670,
            })
        };
        assert_eq!(
            voice_status(&standing(json!({"model": model}), &[], downloading(model))),
            json!({
                "installed": false,
                "installing": true,
                "download": {"done_bytes": 100, "total_bytes": 670},
                "error": null,
            })
        );
        for other in [ENGINE_TARGET, "whisper-small-q5_k_m"] {
            assert_eq!(
                voice_status(&standing(
                    json!({"model": model}),
                    &[model],
                    downloading(other)
                )),
                json!({"installed": true, "installing": false, "download": null, "error": null}),
                "{other}"
            );
        }
        // An engine that isn't there yet, and a load or run that failed
        // (its reason stays on the host): codes only.
        assert_eq!(
            voice_status(&standing(
                json!({"engine": "gentle-voice", "model": model}),
                &[model],
                None
            )),
            json!({"installed": false, "installing": false, "download": null, "error": "voice_unavailable"})
        );
        let mut failed = standing(json!({"model": model}), &[model], None);
        failed.state = EngineState::Failed("C:\\Users\\x\\model.bin: bad".into());
        assert_eq!(
            voice_status(&failed),
            json!({"installed": true, "installing": false, "download": null, "error": "decode_failed"})
        );
        // A failure while the model isn't there is the model missing,
        // which `installed` already says.
        let mut missing = standing(json!({}), &[], None);
        missing.state = EngineState::Failed("choose a dictation model first".into());
        assert_eq!(voice_status(&missing)["error"], Value::Null);
    }
}
