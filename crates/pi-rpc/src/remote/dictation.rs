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

use std::time::Duration;

use serde_json::{Map, Value, json};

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

/// What a server answers about dictation.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DictationStatus {
    pub settings: DictationSettings,
    pub state: EngineState,
}

impl DictationStatus {
    /// `{"settings": {..}, "state": "failed", "error": ".."}`; `error` is
    /// null unless the state is `failed`.
    pub fn to_json(&self) -> Value {
        let (state, error) = match &self.state {
            EngineState::Unloaded => ("unloaded", None),
            EngineState::Loading => ("loading", None),
            EngineState::Loaded => ("loaded", None),
            EngineState::Failed(error) => ("failed", Some(error)),
        };
        json!({"settings": self.settings.to_json(), "state": state, "error": error})
    }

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
        Some(Self {
            settings: DictationSettings::from_saved(Some(settings)),
            state,
        })
    }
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
            };
            assert_eq!(DictationStatus::parse(&status.to_json()), Some(status));
        }
        let loaded = DictationStatus {
            state: EngineState::Loaded,
            ..DictationStatus::default()
        };
        assert_eq!(
            loaded.to_json(),
            json!({"settings": DictationSettings::default().to_json(), "state": "loaded", "error": null})
        );
        assert_eq!(
            DictationStatus::parse(&json!({"settings": {}, "state": "asleep"})),
            None
        );
        assert_eq!(DictationStatus::parse(&json!({"state": "loaded"})), None);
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
}
