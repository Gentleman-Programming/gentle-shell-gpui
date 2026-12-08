//! The dictation worker: a child `gentle-shell-server dictation-worker`
//! that loads one model with transcribe.cpp (`ffi.rs`) and turns audio into
//! text. The server starts it when dictation is needed and kills it to
//! unload the model, so every byte the model held is freed, and a crash in
//! the engine or a GPU driver ends the child, never the server.
//!
//! The server and the worker speak on the worker's stdin and stdout, one
//! JSON object per line:
//!
//! ```text
//! server → worker  {"type":"run","id":1,"samples":N,"language":"es"|null,
//!                    "style":"clean",                   (style absent: verbatim)
//!                    "preferred":["es","en"],           (absent: none)
//!                    "langid":"/…/lang-id.gguf"}        (absent: none)
//!                  then N little-endian f32 (16 kHz mono, -1.0 to 1.0)
//!                  {"type":"devices"}
//! worker → server  {"type":"devices","devices":[{"id","name","description",
//!                    "kind","type","memoryTotal"}]}     first, then on request
//!                  {"type":"loaded","backend":"Vulkan1","device":"…","ms":812,
//!                    "warmupMs":95}                      (+ "fallback":"cpu","reason":"…")
//!                    (+ "languages":["en",…]: the codes a hint may name)
//!                    (+ "langidMs":120 | "langidError":"…": language identification)
//!                  {"type":"text","id":1,"text":"…","ms":140}
//!                    (+ "language":"en": the one it was told, else detected)
//!                    (+ "langidMs" | "langidError": identification, loaded for this run)
//!                  {"type":"error","id":1,"message":"…"}        that run failed
//!                    (+ "backend":true: the GPU's backend failed it, the CPU may not)
//!                  {"type":"rejected","id":4|null,"message":"…"} a request it can't act on
//!                  {"type":"error","id":null,"message":"…"}     the worker's own failure
//! ```
//!
//! `loaded` comes once the model has run one second of silence: the first
//! run on a GPU pays for its setup, and that is better paid before anyone
//! is waiting (`warmupMs`, part of `ms`). When the chosen GPU's backend
//! can't load the model, the worker loads it on the CPU instead and says
//! so with `fallback`.
//!
//! A `rejected` request (a line that isn't one, a run with no samples) had
//! nothing after it, so the worker reads on. An `error` with a null id is
//! the worker's own (no engine, no model, a broken stream) and it exits
//! after it; a run header it can't read is one, because how much audio
//! follows it is unknown and the stream is out of step. Arguments it can't
//! read are told the same way. End of input stops the worker.
//!
//! The style is applied where the model supports it (transcribe.cpp's
//! `TRANSCRIBE_FEATURE_TRANSCRIPT_STYLE`); elsewhere the model's own is
//! kept.
//!
//! A run with no `language` and some `preferred` codes may have one chosen
//! for it ([`choose_preferred`]): with the language identification model
//! (`--langid <file>`, or a run's `langid` for a worker started without
//! one; loaded once its file is there, at start or at the first run that
//! needs it, and warmed up) and audio at least as long as that model
//! needs, the worker identifies the language among the preferred codes the
//! model takes as a hint, and tells the model the most likely one, unless
//! the speech seems to be in none of them ([`MIN_PREFERRED_MASS`]).
//! Otherwise, and when anything in that fails, the model detects the
//! language as with no preference. The `text` reply says the language the
//! model was told, else the one it reports it detected.
//!
//! How loading the identification model went is said once: in `loaded`
//! when it loaded at start (`langidMs`, its load and warm-up, apart from
//! `ms`), else in the `text` of the run that loaded it, the run's `ms`
//! including it (a one-time cost: about 40 ms warm, a few seconds on a
//! cold GPU driver cache, well within a run's time). One that
//! failed to load, or an engine that can't identify languages
//! ([`ffi::Engine::langid_unavailable`], said in `loaded` whatever the
//! arguments), is told with `langidError`; the worker doesn't try it again
//! (the next worker does). A failed identification of one run is only
//! logged.
//!
//! `dictation-worker --list-devices --native <dir>` loads no model: it
//! tells the devices and ends.
//!
//! Native code (the engine, a GPU driver) may print to stdout. On Unix the
//! worker keeps stdout to itself: before loading the engine it takes a
//! copy for the protocol and points fd 1 at stderr. The client skips any
//! line that isn't a reply either way, and on Windows also finds a reply
//! printed right after a partial line.

use std::ffi::OsString;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use pi_rpc::remote::dictation::{Device, DictationSettings, Style};
use serde_json::{Value, json};

use super::ffi;

/// The most audio one run carries: 30 minutes at 16 kHz.
pub const MAX_SAMPLES: usize = 16_000 * 60 * 30;
/// The longest request line the worker reads; a run header is far shorter.
const MAX_LINE: u64 = 64 * 1024;
/// The longest reply line the client reads; a longer one is skipped.
const MAX_REPLY_LINE: u64 = 1024 * 1024;
/// The silence the model runs once before it is reported loaded.
const WARMUP_SAMPLES: usize = 16_000;
/// How long a killed worker has to end before it is left to a thread that
/// waits for it.
const REAP_WAIT: Duration = Duration::from_secs(2);

const USAGE: &str = "usage: gentle-shell-server dictation-worker --native <dir> --model <file> \
                     [--device <json>] [--threads <n>] [--langid <file>]";

/// The least share of the probability the preferred languages must hold
/// together for language identification's choice among them to be used:
/// below it the speech is probably in another language, which the model
/// then detects itself. Low on purpose: identification is restricted to the
/// preferred codes, and synthetic or noisy speech spreads its probability
/// thin (an English test clip gave English 0.30 of the whole, against 0.005
/// for Spanish and French together).
pub const MIN_PREFERRED_MASS: f32 = 0.05;

const LIST_USAGE: &str =
    "usage: gentle-shell-server dictation-worker --list-devices --native <dir>";

/// How the engine classifies a device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceType {
    Cpu,
    /// A discrete GPU, with its own memory.
    Gpu,
    /// An integrated GPU, sharing the system's memory.
    Igpu,
    /// A host-memory accelerator (BLAS, AMX); never a model's own device.
    Accel,
}

impl DeviceType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cpu => "cpu",
            Self::Gpu => "gpu",
            Self::Igpu => "igpu",
            Self::Accel => "accel",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        [Self::Cpu, Self::Gpu, Self::Igpu, Self::Accel]
            .into_iter()
            .find(|kind| kind.as_str() == text)
    }
}

/// A device the engine can run a model on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineDevice {
    /// Stable across runs: what `Device::Gpu` keeps.
    pub id: String,
    /// Its place in the engine's list, in this process only.
    pub index: i32,
    pub name: String,
    pub description: String,
    /// The vendor backend: `cpu`, `vulkan`, `metal`, `cuda`…
    pub kind: String,
    pub device_type: DeviceType,
    /// Its memory in bytes, as the backend reports it (0: unknown).
    pub memory_total: u64,
}

impl EngineDevice {
    fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "description": self.description,
            "kind": self.kind,
            "type": self.device_type.as_str(),
            "memoryTotal": self.memory_total,
        })
    }

    fn parse(value: &Value, index: i32) -> Option<Self> {
        let text = |key: &str| value.get(key).and_then(Value::as_str).map(String::from);
        Some(Self {
            id: text("id")?,
            index,
            name: text("name")?,
            description: text("description")?,
            kind: text("kind")?,
            device_type: DeviceType::parse(value.get("type")?.as_str()?)?,
            memory_total: value.get("memoryTotal")?.as_u64()?,
        })
    }
}

/// What the server asks the worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    /// Transcribe the `samples` floats that follow this line.
    Run {
        id: u64,
        samples: usize,
        language: Option<String>,
        style: Style,
        /// What to choose among when `language` is `None`, in order.
        preferred: Vec<String>,
        /// The language identification model, for a worker started
        /// without it.
        langid: Option<PathBuf>,
    },
    Devices,
}

/// What the worker read next from its input.
#[derive(Debug, Clone, PartialEq)]
pub enum Next {
    End,
    Run {
        id: u64,
        language: Option<String>,
        style: Style,
        preferred: Vec<String>,
        langid: Option<PathBuf>,
        pcm: Vec<f32>,
    },
    Devices,
    /// A line it can't act on; nothing followed it, so reading goes on.
    Rejected {
        id: Option<u64>,
        message: String,
    },
}

/// What the worker answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    Loaded {
        backend: String,
        device: String,
        /// Loading and warming up the model (language identification
        /// apart).
        ms: u64,
        /// The warm-up run alone.
        warmup_ms: u64,
        /// Why it runs on the CPU instead of the GPU asked for.
        fallback: Option<String>,
        /// The codes a language hint may name; empty: it takes none.
        languages: Vec<String>,
        /// How loading language identification went, if it was tried.
        langid: Option<LangidNews>,
    },
    Text {
        id: u64,
        text: String,
        ms: u64,
        /// The language the model was told, else the one it detected.
        language: Option<String>,
        /// How loading language identification for this run went, if it
        /// was tried.
        langid: Option<LangidNews>,
    },
    /// A run that failed (`id`), or the worker's own failure (`None`),
    /// after which it ends.
    Error {
        id: Option<u64>,
        message: String,
        /// The GPU's backend failed the run (a device lost, a driver
        /// fault): the model may still run on the CPU.
        backend: bool,
    },
    /// A request it couldn't act on; it reads on.
    Rejected {
        id: Option<u64>,
        message: String,
    },
    Devices(Vec<EngineDevice>),
}

/// How loading the language identification model went (`langidMs` or
/// `langidError` in a reply).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LangidNews {
    /// Loaded and warmed up in this many milliseconds.
    Ready(u64),
    /// It can't be used by this worker, for this reason.
    Failed(String),
}

impl LangidNews {
    /// Its fields, added to `reply`.
    fn put(news: Option<&Self>, reply: &mut Value) {
        match news {
            Some(Self::Ready(ms)) => reply["langidMs"] = json!(ms),
            Some(Self::Failed(why)) => reply["langidError"] = json!(why),
            None => {}
        }
    }

    /// Read from a reply's fields; an error wins.
    fn read(reply: &Value) -> Option<Self> {
        if let Some(why) = text_or_none(reply, "langidError") {
            return Some(Self::Failed(why));
        }
        reply
            .get("langidMs")
            .and_then(Value::as_u64)
            .map(Self::Ready)
    }
}

/// Where a model runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement<'a> {
    Gpu(&'a EngineDevice),
    Cpu,
}

/// `request` as its line.
pub fn encode_request(request: &Request) -> String {
    let value = match request {
        Request::Run {
            id,
            samples,
            language,
            style,
            preferred,
            langid,
        } => {
            let mut run =
                json!({"type": "run", "id": id, "samples": samples, "language": language});
            if *style != Style::Verbatim {
                run["style"] = json!(style.as_str());
            }
            if !preferred.is_empty() {
                run["preferred"] = json!(preferred);
            }
            // A path that isn't UTF-8 couldn't be loaded anyway.
            if let Some(langid) = langid.as_deref().and_then(Path::to_str) {
                run["langid"] = json!(langid);
            }
            run
        }
        Request::Devices => json!({"type": "devices"}),
    };
    format!("{value}\n")
}

/// A run: its header line, then `pcm` as little-endian f32.
pub fn encode_run(
    id: u64,
    language: Option<&str>,
    preferred: &[String],
    langid: Option<&Path>,
    style: Style,
    pcm: &[f32],
) -> Vec<u8> {
    let header = encode_request(&Request::Run {
        id,
        samples: pcm.len(),
        language: language.map(String::from),
        style,
        preferred: preferred.to_vec(),
        langid: langid.map(Path::to_path_buf),
    });
    let mut bytes = Vec::with_capacity(header.len() + pcm.len() * 4);
    bytes.extend_from_slice(header.as_bytes());
    for sample in pcm {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    bytes
}

/// A request line, as [`encode_request`] writes it.
pub fn decode_request(line: &str) -> Result<Request, String> {
    let value = json_object(line).ok_or("a request must be a JSON object")?;
    match value.get("type").and_then(Value::as_str) {
        Some("devices") => Ok(Request::Devices),
        Some("run") => {
            let id = value
                .get("id")
                .and_then(Value::as_u64)
                .ok_or("a run needs a numeric id")?;
            let samples = value
                .get("samples")
                .and_then(Value::as_u64)
                .and_then(|samples| usize::try_from(samples).ok())
                .ok_or("a run needs its number of samples")?;
            // Empty, like null, leaves the language to the model.
            let language = match value.get("language") {
                None | Some(Value::Null) => None,
                Some(Value::String(language)) => {
                    Some(language.trim()).filter(|language| !language.is_empty())
                }
                Some(_) => return Err("language must be a string or null".into()),
            };
            let style = match value.get("style").and_then(Value::as_str) {
                None if value.get("style").is_none_or(Value::is_null) => Style::Verbatim,
                Some("verbatim") => Style::Verbatim,
                Some("clean") => Style::Clean,
                _ => return Err("style must be verbatim or clean".into()),
            };
            let preferred = match value.get("preferred") {
                None | Some(Value::Null) => Vec::new(),
                Some(Value::Array(codes)) => codes
                    .iter()
                    .map(|code| code.as_str().map(String::from))
                    .collect::<Option<Vec<_>>>()
                    .ok_or("preferred must be a list of language codes")?,
                Some(_) => return Err("preferred must be a list of language codes".into()),
            };
            let langid = match value.get("langid") {
                None | Some(Value::Null) => None,
                Some(Value::String(path)) if !path.is_empty() => Some(PathBuf::from(path)),
                Some(_) => return Err("langid must be a file's path".into()),
            };
            Ok(Request::Run {
                id,
                samples,
                language: language.map(String::from),
                style,
                preferred,
                langid,
            })
        }
        Some(other) => Err(format!("unknown request type {other:?}")),
        None => Err("unknown request type".into()),
    }
}

/// The next request on `input`, with a run's audio. A line that can't be
/// acted on comes back as [`Next::Rejected`]; an error means the stream
/// can't be trusted any more (audio cut short, a run header it can't read
/// or too long to read, a line with no end).
pub fn read_request(input: &mut impl BufRead) -> io::Result<Next> {
    let mut line = Vec::new();
    input.by_ref().take(MAX_LINE).read_until(b'\n', &mut line)?;
    if line.is_empty() {
        return Ok(Next::End);
    }
    if line.last() != Some(&b'\n') {
        return Err(if line.len() as u64 >= MAX_LINE {
            io::Error::new(io::ErrorKind::InvalidData, "a request line is too long")
        } else {
            io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "the input ended inside a request",
            )
        });
    }
    let Ok(line) = std::str::from_utf8(&line) else {
        return Ok(Next::Rejected {
            id: None,
            message: "a request must be a JSON object".into(),
        });
    };
    match decode_request(line) {
        // Audio may follow it, and how much is unknown.
        Err(message) if is_run(line) => Err(io::Error::new(io::ErrorKind::InvalidData, message)),
        Err(message) => Ok(Next::Rejected {
            id: json_object(line).and_then(|value| value.get("id")?.as_u64()),
            message,
        }),
        Ok(Request::Devices) => Ok(Next::Devices),
        Ok(Request::Run { id, samples: 0, .. }) => Ok(Next::Rejected {
            id: Some(id),
            message: "a run needs at least one sample".into(),
        }),
        Ok(Request::Run { samples, .. }) if samples > MAX_SAMPLES => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("a run carries at most {MAX_SAMPLES} samples"),
        )),
        Ok(Request::Run {
            id,
            samples,
            language,
            style,
            preferred,
            langid,
        }) => {
            // Grown as it arrives: a header alone doesn't get the most
            // audio a run may carry set aside.
            let wanted = samples * 4;
            let mut bytes = Vec::with_capacity(wanted.min(1 << 20));
            input.by_ref().take(wanted as u64).read_to_end(&mut bytes)?;
            if bytes.len() != wanted {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "the input ended inside a run's audio",
                ));
            }
            let pcm = bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|&sample| f32::from_le_bytes(sample))
                .collect();
            Ok(Next::Run {
                id,
                language,
                style,
                preferred,
                langid,
                pcm,
            })
        }
    }
}

/// Whether `line` is meant as a run header, readable or not.
fn is_run(line: &str) -> bool {
    json_object(line).is_some_and(|value| value.get("type").and_then(Value::as_str) == Some("run"))
}

/// `reply` as its line.
pub fn encode_reply(reply: &Reply) -> String {
    let value = match reply {
        Reply::Loaded {
            backend,
            device,
            ms,
            warmup_ms,
            fallback,
            languages,
            langid,
        } => {
            let mut value = json!({
                "type": "loaded", "backend": backend, "device": device, "ms": ms,
                "warmupMs": warmup_ms,
            });
            if let Some(reason) = fallback {
                value["fallback"] = json!("cpu");
                value["reason"] = json!(reason);
            }
            if !languages.is_empty() {
                value["languages"] = json!(languages);
            }
            LangidNews::put(langid.as_ref(), &mut value);
            value
        }
        Reply::Text {
            id,
            text,
            ms,
            language,
            langid,
        } => {
            let mut value = json!({"type": "text", "id": id, "text": text, "ms": ms});
            if let Some(language) = language {
                value["language"] = json!(language);
            }
            LangidNews::put(langid.as_ref(), &mut value);
            value
        }
        Reply::Error {
            id,
            message,
            backend,
        } => {
            let mut value = json!({"type": "error", "id": id, "message": message});
            if *backend {
                value["backend"] = json!(true);
            }
            value
        }
        Reply::Rejected { id, message } => {
            json!({"type": "rejected", "id": id, "message": message})
        }
        Reply::Devices(devices) => json!({
            "type": "devices",
            "devices": devices.iter().map(EngineDevice::to_json).collect::<Vec<_>>(),
        }),
    };
    format!("{value}\n")
}

/// A reply line, as [`encode_reply`] writes it.
pub fn decode_reply(line: &str) -> Result<Reply, String> {
    let value = json_object(line).ok_or("a reply must be a JSON object")?;
    let text = |key: &str| value.get(key).and_then(Value::as_str).map(String::from);
    let number = |key: &str| value.get(key).and_then(Value::as_u64);
    match value.get("type").and_then(Value::as_str) {
        Some("loaded") => {
            let (Some(backend), Some(device), Some(ms), Some(warmup_ms)) = (
                text("backend"),
                text("device"),
                number("ms"),
                number("warmupMs"),
            ) else {
                return Err("a loaded reply needs backend, device, ms and warmupMs".into());
            };
            let fallback = match value.get("fallback") {
                None | Some(Value::Null) => None,
                Some(Value::String(to)) if to == "cpu" => {
                    Some(text("reason").ok_or("a loaded reply with a fallback needs its reason")?)
                }
                Some(_) => return Err("a loaded reply can only fall back to cpu".into()),
            };
            let languages = match value.get("languages") {
                None | Some(Value::Null) => Vec::new(),
                Some(codes) => codes
                    .as_array()
                    .and_then(|codes| {
                        codes
                            .iter()
                            .map(|code| code.as_str().map(String::from))
                            .collect::<Option<Vec<_>>>()
                    })
                    .ok_or("a loaded reply's languages must be a list of codes")?,
            };
            Ok(Reply::Loaded {
                backend,
                device,
                ms,
                warmup_ms,
                fallback,
                languages,
                langid: LangidNews::read(&value),
            })
        }
        Some("text") => match (number("id"), text("text"), number("ms")) {
            (Some(id), Some(text), Some(ms)) => Ok(Reply::Text {
                id,
                text,
                ms,
                language: text_or_none(&value, "language"),
                langid: LangidNews::read(&value),
            }),
            _ => Err("a text reply needs id, text and ms".into()),
        },
        Some("error") => Ok(Reply::Error {
            id: number("id"),
            message: text("message").ok_or("an error reply needs a message")?,
            backend: value.get("backend").and_then(Value::as_bool) == Some(true),
        }),
        Some("rejected") => Ok(Reply::Rejected {
            id: number("id"),
            message: text("message").ok_or("a rejected reply needs a message")?,
        }),
        Some("devices") => {
            let devices = value
                .get("devices")
                .and_then(Value::as_array)
                .ok_or("a devices reply needs a list of devices")?;
            (0..)
                .zip(devices)
                .map(|(index, device)| EngineDevice::parse(device, index))
                .collect::<Option<Vec<_>>>()
                .map(Reply::Devices)
                .ok_or_else(|| {
                    "a device needs id, name, description, kind, type and memoryTotal".into()
                })
        }
        Some(other) => Err(format!("unknown reply type {other:?}")),
        None => Err("unknown reply type".into()),
    }
}

/// `value[key]` when it is text that isn't empty.
fn text_or_none(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(String::from)
}

fn json_object(line: &str) -> Option<Value> {
    serde_json::from_str::<Value>(line.trim())
        .ok()
        .filter(Value::is_object)
}

/// Where the `setting` puts the model among `devices`: automatic takes the
/// discrete GPU with the most memory, else the integrated GPU with the
/// most, else the CPU (ties keep the engine's order); a chosen GPU must be
/// there; the CPU is always there.
pub fn choose_device<'a>(
    devices: &'a [EngineDevice],
    setting: &Device,
) -> Result<Placement<'a>, String> {
    let largest = |device_type: DeviceType| {
        devices
            .iter()
            .rev()
            .filter(|device| device.device_type == device_type)
            .max_by_key(|device| device.memory_total)
    };
    match setting {
        Device::Auto => Ok(largest(DeviceType::Gpu)
            .or_else(|| largest(DeviceType::Igpu))
            .map_or(Placement::Cpu, Placement::Gpu)),
        Device::Gpu(id) => devices
            .iter()
            .find(|device| {
                device.id == *id && matches!(device.device_type, DeviceType::Gpu | DeviceType::Igpu)
            })
            .map(Placement::Gpu)
            .ok_or_else(|| format!("the GPU {id} is not available; choose another device")),
        Device::Cpu(_) => Ok(Placement::Cpu),
    }
}

/// The primary subtag of a language code (`en` of `en-US`).
fn primary(code: &str) -> &str {
    code.split('-').next().unwrap_or(code)
}

/// Whether a model advertising `languages` takes `code` as a hint: listed,
/// or its primary subtag is (transcribe.cpp takes a region form of an
/// advertised code).
fn takes(languages: &[String], code: &str) -> bool {
    languages.iter().any(|listed| {
        listed.eq_ignore_ascii_case(code) || listed.eq_ignore_ascii_case(primary(code))
    })
}

/// A preferred code language identification may choose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    /// As the settings have it: what the model is told when chosen.
    pub code: String,
    /// What the identification model knows it by: the code, else its
    /// primary subtag (it has no region forms).
    pub asked: String,
    /// Its label in the identification model.
    pub index: i32,
}

/// What language identification chooses among for a run: each `preferred`
/// code, in order, that the model takes as a hint (`languages`) and the
/// identification model has a label for (`label`, tried with the code and
/// then its primary subtag); a code whose label an earlier one has is left
/// out. Empty: nothing to choose among.
pub fn langid_choices(
    preferred: &[String],
    languages: &[String],
    label: impl Fn(&str) -> Option<i32>,
) -> Vec<Choice> {
    let mut choices: Vec<Choice> = Vec::new();
    for code in preferred {
        if !takes(languages, code) {
            continue;
        }
        let Some((asked, index)) = [code.as_str(), primary(code)]
            .into_iter()
            .find_map(|asked| label(asked).map(|index| (asked, index)))
        else {
            continue;
        };
        if choices.iter().all(|seen| seen.index != index) {
            choices.push(Choice {
                code: code.clone(),
                asked: asked.to_string(),
                index,
            });
        }
    }
    choices
}

/// The preferred code to tell the model, from what language identification
/// found among `choices` (ranked labels, most likely first, and the share
/// of the whole probability they hold together): the most likely one's
/// code, unless that share is below [`MIN_PREFERRED_MASS`] (the speech is
/// probably in another language) or nothing was ranked.
pub fn choose_preferred(choices: &[Choice], found: &ffi::Identified) -> Option<String> {
    // NaN, which compares as nothing, is no share at all.
    let enough = found
        .allowed_mass
        .partial_cmp(&MIN_PREFERRED_MASS)
        .is_some_and(|order| order.is_ge());
    if !enough {
        return None;
    }
    let best = found.ranked.first()?;
    choices
        .iter()
        .find(|choice| choice.index == *best)
        .map(|choice| choice.code.clone())
}

/// What the worker is started with.
#[derive(Debug, Clone, PartialEq, Eq)]
struct WorkerArgs {
    /// The transcribe.cpp bundle folder.
    native: PathBuf,
    /// The GGUF model file.
    model: PathBuf,
    device: Device,
    /// CPU threads; 0 lets the engine choose.
    threads: u16,
    /// The language identification model, used once it is there.
    langid: Option<PathBuf>,
}

impl WorkerArgs {
    /// The arguments after `dictation-worker`.
    fn parse(args: &[String]) -> Result<Self, String> {
        let (mut native, mut model) = (None, None);
        let (mut device, mut threads, mut langid) = (Device::Auto, 0, None);
        let mut args = args.iter();
        while let Some(flag) = args.next() {
            let value = args.next().ok_or_else(|| format!("{flag} needs a value"))?;
            match flag.as_str() {
                "--native" => native = Some(PathBuf::from(value)),
                "--model" => model = Some(PathBuf::from(value)),
                "--langid" => langid = Some(PathBuf::from(value)),
                "--device" => device = parse_device(value)?,
                "--threads" => {
                    threads = value
                        .parse()
                        .map_err(|_| "--threads must be a number from 0 to 65535".to_string())?
                }
                other => return Err(format!("unknown option {other:?}; {USAGE}")),
            }
        }
        Ok(Self {
            native: native.ok_or(USAGE)?,
            model: model.ok_or(USAGE)?,
            device,
            threads,
            langid,
        })
    }

    /// The command line that starts a worker with these, after the program.
    fn to_args(&self) -> Vec<OsString> {
        let mut args: Vec<OsString> = vec![
            "dictation-worker".into(),
            "--native".into(),
            self.native.clone().into(),
            "--model".into(),
            self.model.clone().into(),
            "--device".into(),
            device_json(&self.device).into(),
            "--threads".into(),
            self.threads.to_string().into(),
        ];
        if let Some(langid) = &self.langid {
            args.extend(["--langid".into(), langid.clone().into()]);
        }
        args
    }
}

/// A device setting as the settings file keeps it.
fn device_json(device: &Device) -> String {
    let settings = DictationSettings {
        device: device.clone(),
        ..DictationSettings::default()
    };
    settings.to_json()["device"].to_string()
}

/// A device setting from `--device`, by the settings file's own rules.
fn parse_device(text: &str) -> Result<Device, String> {
    let value: Value =
        serde_json::from_str(text).map_err(|_| "--device must be a JSON object".to_string())?;
    DictationSettings::merged(&DictationSettings::default(), &json!({"device": value}))
        .map(|settings| settings.device)
}

/// The engine folder `--list-devices` is given (the arguments after it).
fn list_args(args: &[String]) -> Result<PathBuf, String> {
    match args {
        [flag, native] if flag == "--native" => Ok(PathBuf::from(native)),
        _ => Err(LIST_USAGE.into()),
    }
}

/// The command line that lists the devices of the engine in `native`,
/// after the program.
fn list_devices_args(native: &Path) -> Vec<OsString> {
    vec![
        "dictation-worker".into(),
        "--list-devices".into(),
        "--native".into(),
        native.into(),
    ]
}

/// `gentle-shell-server dictation-worker`: load the model and answer runs
/// on stdin and stdout until stdin ends; with `--list-devices`, tell the
/// devices and end. A failure, bad arguments included, is also told on
/// stdout as the worker's own error, so the server can show why.
pub fn run_worker(args: &[String]) -> Result<()> {
    let mut output = protocol_output();
    let result = match args.split_first() {
        Some((flag, rest)) if flag == "--list-devices" => list_args(rest)
            .map_err(|message| anyhow!(message))
            .and_then(|native| {
                let engine = ffi::Engine::open(&native)?;
                send(&mut output, &Reply::Devices(engine.devices()))?;
                Ok(())
            }),
        _ => WorkerArgs::parse(args)
            .map_err(|message| anyhow!(message))
            .and_then(|args| serve(&args, &mut io::stdin().lock(), &mut output)),
    };
    if let Err(error) = &result {
        let _ = send(
            &mut output,
            &Reply::Error {
                id: None,
                message: format!("{error:#}"),
                backend: false,
            },
        );
    }
    result
}

/// Where replies go. On Unix, a copy of stdout kept for the protocol
/// alone, with fd 1 pointed at stderr, so what the engine or a GPU driver
/// prints lands in the log instead of among the replies. On Windows
/// stdout stays shared: native code there writes through the C runtime's
/// own copy of the handle, which this program can't re-point without a
/// crate it doesn't take on; the client skips lines that aren't replies.
fn protocol_output() -> Box<dyn Write> {
    #[cfg(unix)]
    {
        match private_stdout() {
            Ok(protocol) => return Box::new(protocol),
            Err(error) => eprintln!("dictation worker: replies share stdout: {error}"),
        }
    }
    Box::new(io::stdout())
}

/// A copy of stdout for this process alone, with fd 1 then pointed at
/// stderr.
#[cfg(unix)]
fn private_stdout() -> io::Result<std::fs::File> {
    use std::ffi::c_int;
    use std::os::fd::{AsFd as _, AsRawFd as _};
    unsafe extern "C" {
        fn dup2(old: c_int, new: c_int) -> c_int;
    }
    let stdout = io::stdout();
    stdout.lock().flush()?;
    let protocol = stdout.as_fd().try_clone_to_owned()?;
    // SAFETY: fds 1 and 2 are open in this process; `dup2` atomically makes
    // fd 1 another name for what fd 2 is. Nothing owns fd 1's old file but
    // `protocol`, a separate descriptor of it.
    if unsafe { dup2(io::stderr().as_raw_fd(), stdout.as_raw_fd()) } == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(std::fs::File::from(protocol))
}

/// Open the engine, tell the devices, load the model where `args` says,
/// then answer `input` on `output`.
fn serve(args: &WorkerArgs, input: &mut impl BufRead, output: &mut impl Write) -> Result<()> {
    if !args.model.is_file() {
        bail!("no model at {}", args.model.display());
    }
    let engine = ffi::Engine::open(&args.native)?;
    let devices = engine.devices();
    send(output, &Reply::Devices(devices.clone()))?;
    let gpu = match choose_device(&devices, &args.device).map_err(|message| anyhow!(message))? {
        Placement::Gpu(device) => Some(device.index),
        Placement::Cpu => None,
    };
    let silence = vec![0.0; WARMUP_SAMPLES];
    let (mut session, ready) = get_ready(
        gpu,
        |gpu| engine.load(&args.model, gpu, args.threads),
        |session| session.run(&silence, None, Style::Verbatim).map(drop),
    )?;
    let languages = session.languages().unwrap_or_else(|error| {
        eprintln!("dictation worker: {error:#}; no language hints");
        Vec::new()
    });
    // Where the model runs, the identification model runs too.
    let langid_gpu = gpu.filter(|_| ready.fallback.is_none());
    let load_langid = |file: &Path| {
        let mut langid = engine
            .load_langid(file, langid_gpu, args.threads)
            .map_err(|failed| format!("{:#}", failed.error))?;
        // A first run on a GPU pays for its setup.
        if let Err(error) = langid.run(&silence, &[]) {
            eprintln!("dictation worker: language identification's warm-up failed: {error:#}");
        }
        Ok(langid)
    };
    let (mut identifier, mut news) = match engine.langid_unavailable() {
        Some(why) => (
            Identifier::Failed,
            Some(LangidNews::Failed(format!(
                "no language identification: {why}"
            ))),
        ),
        None => (Identifier::Waiting(args.langid.clone()), None),
    };
    // A model that takes no hint has no use for it.
    if news.is_none() && !languages.is_empty() {
        news = identifier.get(None, load_langid).1;
    }
    send(
        output,
        &Reply::Loaded {
            backend: session.backend(),
            device: session.device(),
            ms: ready.ms,
            warmup_ms: ready.warmup_ms,
            fallback: ready.fallback,
            languages: languages.clone(),
            langid: news,
        },
    )?;
    // How loading it for a run went, until a run is answered with it.
    let mut pending = None;
    answer(input, output, &devices, |asked| {
        let ran = run_in_language(
            asked.language,
            asked.preferred,
            &languages,
            || {
                let (langid, loaded) = identifier.get(asked.langid, load_langid);
                pending = loaded.or(pending.take());
                pick_preferred(langid?, asked.pcm, asked.preferred, &languages)
            },
            |hint| {
                let text = session.run(asked.pcm, hint, asked.style)?;
                Ok((text, session.detected_language()))
            },
        );
        let (text, language) = ran?;
        Ok(Said {
            text,
            language,
            langid: pending.take(),
        })
    })?;
    Ok(())
}

/// One run's text and its language: `language` when asked; else, with
/// `preferred` codes and a model that takes a hint (one advertising
/// `languages`), the one `identify` chooses among them, if any; else none,
/// and the model detects it. `run` transcribes with that hint and says the
/// language the model detected; the language said is the hint, else that.
fn run_in_language(
    language: Option<&str>,
    preferred: &[String],
    languages: &[String],
    identify: impl FnOnce() -> Option<String>,
    run: impl FnOnce(Option<&str>) -> Result<(String, Option<String>), ffi::Failure>,
) -> Result<(String, Option<String>), ffi::Failure> {
    let hint = match language {
        Some(language) => Some(language.to_string()),
        // A model that advertises no codes takes no hint.
        None if preferred.is_empty() || languages.is_empty() => None,
        None => identify(),
    };
    let (text, detected) = run(hint.as_deref())?;
    Ok((text, hint.or(detected)))
}

/// The language identification model of a worker: loaded once its file
/// is known and there, then kept. One that failed to load, or an engine
/// that can't identify languages, isn't tried again by this worker.
enum Identifier<L> {
    /// Not loaded yet: its file, once known.
    Waiting(Option<PathBuf>),
    Ready(L),
    Failed,
}

impl<L> Identifier<L> {
    /// The model, loaded with `load` (which warms it up) if it wasn't and
    /// its file is known (from the start, else `file`, a run's) and there
    /// now; with how loading went, when it was tried just now.
    fn get(
        &mut self,
        file: Option<&Path>,
        load: impl FnOnce(&Path) -> Result<L, String>,
    ) -> (Option<&mut L>, Option<LangidNews>) {
        let mut news = None;
        if let Self::Waiting(known) = self {
            if known.is_none() {
                *known = file.map(Path::to_path_buf);
            }
            if let Some(path) = known.clone().filter(|path| path.is_file()) {
                let started = Instant::now();
                *self = match load(&path) {
                    Ok(langid) => {
                        news = Some(LangidNews::Ready(millis(started)));
                        Self::Ready(langid)
                    }
                    Err(why) => {
                        eprintln!("dictation worker: no language identification: {why}");
                        news = Some(LangidNews::Failed(why));
                        Self::Failed
                    }
                };
            }
        }
        let langid = match self {
            Self::Ready(langid) => Some(langid),
            Self::Waiting(_) | Self::Failed => None,
        };
        (langid, news)
    }
}

/// The preferred code `langid` chooses for `pcm` among those the model
/// takes (`languages`), by [`langid_choices`] and [`choose_preferred`];
/// `None` (logged when it failed) leaves the language to the model.
fn pick_preferred(
    langid: &mut ffi::LangId,
    pcm: &[f32],
    preferred: &[String],
    languages: &[String],
) -> Option<String> {
    let choices = langid_choices(preferred, languages, |code| langid.label(code));
    let shortest = usize::try_from(langid.min_audio_ms).unwrap_or_default() * 16;
    if choices.is_empty() || pcm.len() < shortest {
        return None;
    }
    let allowed: Vec<&str> = choices.iter().map(|choice| choice.asked.as_str()).collect();
    match langid.run(pcm, &allowed) {
        Ok(found) => choose_preferred(&choices, &found),
        Err(error) => {
            eprintln!("dictation worker: {error:#}; the model detects the language");
            None
        }
    }
}

/// How a model got ready.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Ready {
    /// Loading and warming up.
    ms: u64,
    warmup_ms: u64,
    /// Why it runs on the CPU instead of the GPU asked for.
    fallback: Option<String>,
}

/// Load a model with `load` on the GPU at `gpu` (or the CPU), then run
/// `warm_up` on it once. A GPU whose backend fails to load it, or to run
/// the warm-up, gets one retry on the CPU; any other load failure is the
/// answer. Any other warm-up failure is only logged: a model may refuse
/// pure silence, and a real fault shows on the first run anyway.
fn get_ready<S>(
    gpu: Option<i32>,
    mut load: impl FnMut(Option<i32>) -> Result<S, ffi::Failure>,
    mut warm_up: impl FnMut(&mut S) -> Result<(), ffi::Failure>,
) -> Result<(S, Ready)> {
    let started = Instant::now();
    let (mut session, mut fallback) = match load(gpu) {
        Ok(session) => (session, None),
        Err(failed) if gpu.is_some() && failed.backend => {
            let reason = format!("{:#}", failed.error);
            eprintln!("dictation worker: {reason}; loading the model on the CPU instead");
            let session =
                load(None).map_err(|cpu| anyhow!("{reason}; on the CPU too: {:#}", cpu.error))?;
            (session, Some(reason))
        }
        Err(failed) => return Err(failed.error),
    };
    let mut warming = Instant::now();
    match warm_up(&mut session) {
        Ok(()) => {}
        Err(failed) if gpu.is_some() && fallback.is_none() && failed.backend => {
            let reason = format!("the warm-up run failed: {:#}", failed.error);
            eprintln!("dictation worker: {reason}; loading the model on the CPU instead");
            // The GPU's copy goes first: both may not fit.
            drop(session);
            session = load(None).map_err(|cpu| anyhow!("{reason}; on the CPU: {:#}", cpu.error))?;
            fallback = Some(reason);
            warming = Instant::now();
            if let Err(failed) = warm_up(&mut session) {
                eprintln!(
                    "dictation worker: the warm-up run failed: {:#}",
                    failed.error
                );
            }
        }
        Err(failed) => {
            eprintln!(
                "dictation worker: the warm-up run failed: {:#}",
                failed.error
            );
        }
    }
    let ready = Ready {
        warmup_ms: millis(warming),
        ms: millis(started),
        fallback,
    };
    Ok((session, ready))
}

/// One run, as the worker read it.
struct Asked<'a> {
    pcm: &'a [f32],
    language: Option<&'a str>,
    style: Style,
    preferred: &'a [String],
    /// The language identification model's file, sent with the run.
    langid: Option<&'a Path>,
}

/// What a run gave: its text, its language when known, and how loading
/// language identification went when that was tried for it (or for a run
/// before it that failed).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Said {
    text: String,
    language: Option<String>,
    langid: Option<LangidNews>,
}

type Ran = Result<Said, ffi::Failure>;

/// Answer each request on `input` until it ends, transcribing runs with
/// `transcribe`; a run its backend failed says so.
fn answer(
    input: &mut impl BufRead,
    output: &mut impl Write,
    devices: &[EngineDevice],
    mut transcribe: impl FnMut(Asked<'_>) -> Ran,
) -> io::Result<()> {
    loop {
        let reply = match read_request(input)? {
            Next::End => return Ok(()),
            Next::Devices => Reply::Devices(devices.to_vec()),
            Next::Rejected { id, message } => Reply::Rejected { id, message },
            Next::Run {
                id,
                language,
                style,
                preferred,
                langid,
                pcm,
            } => {
                let started = Instant::now();
                let asked = Asked {
                    pcm: &pcm,
                    language: language.as_deref(),
                    style,
                    preferred: &preferred,
                    langid: langid.as_deref(),
                };
                match transcribe(asked) {
                    Ok(said) => Reply::Text {
                        id,
                        text: said.text,
                        ms: millis(started),
                        language: said.language,
                        langid: said.langid,
                    },
                    Err(failed) => Reply::Error {
                        id: Some(id),
                        message: format!("{:#}", failed.error),
                        backend: failed.backend,
                    },
                }
            }
        };
        send(output, &reply)?;
    }
}

fn send(output: &mut impl Write, reply: &Reply) -> io::Result<()> {
    output.write_all(encode_reply(reply).as_bytes())?;
    output.flush()
}

fn millis(since: Instant) -> u64 {
    u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// The model as the worker loaded it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Loaded {
    /// The backend it landed on, as the engine names it, such as `Vulkan1` or `CPU`.
    pub backend: String,
    /// The device, as people know it.
    pub device: String,
    /// How long loading took, warm-up included (language identification
    /// apart).
    pub ms: u64,
    /// How long the warm-up run took.
    pub warmup_ms: u64,
    /// Why it runs on the CPU instead of the GPU asked for.
    pub fallback: Option<String>,
    /// The codes a language hint may name; empty: it takes none.
    pub languages: Vec<String>,
    /// How loading language identification went, if it was tried.
    pub langid: Option<LangidNews>,
}

/// One run's text, how long it took and its language, when known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transcript {
    pub text: String,
    pub ms: u64,
    pub language: Option<String>,
    /// How loading language identification for it went, if it was tried.
    pub langid: Option<LangidNews>,
}

/// A run the GPU's backend failed (its error said `"backend":true`): the
/// same model may still run on the CPU. Found in a failed run's error with
/// `downcast_ref`.
#[derive(Debug)]
pub struct BackendFailure(pub String);

impl std::fmt::Display for BackendFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for BackendFailure {}

/// Kills a worker from another thread, even while it loads its model;
/// one already stopped is left alone (its process id may be another's by
/// then).
#[derive(Clone)]
pub struct Killer(Arc<Mutex<Option<Child>>>);

impl Killer {
    pub fn kill(&self) {
        if let Some(child) = self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_mut()
        {
            let _ = child.kill();
        }
    }

    /// Whether `other` kills the same worker.
    pub fn same(&self, other: &Killer) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// The process id of the worker it kills, until that worker is
    /// stopped.
    #[cfg(all(test, unix))]
    pub fn pid(&self) -> Option<u32> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(Child::id)
    }
}

/// This program, to start a worker as: the server re-executed.
pub fn this_program() -> Result<Command> {
    let program = std::env::current_exe()
        .context("could not find this program to start the dictation worker")?;
    Ok(pi_rpc::command(program))
}

/// The devices of the engine in `native`, from a worker started with
/// `program` (no model loaded), waiting at most `timeout`. `started` is
/// given what kills that worker from another thread as soon as it runs;
/// `reaped` runs once it is gone, and `stuck` first if it is still there
/// after its kill (see [`WorkerProcess::stop_then`]); `reaped` runs at
/// once when it couldn't start.
pub fn list_devices(
    mut program: Command,
    native: &Path,
    timeout: Duration,
    started: impl FnOnce(Killer),
    reaped: impl FnOnce() + Send + 'static,
    stuck: impl FnOnce(u32),
) -> Result<Vec<EngineDevice>> {
    program.args(list_devices_args(native));
    let mut worker = match WorkerProcess::launch(program) {
        Ok(worker) => worker,
        Err(error) => {
            reaped();
            return Err(error);
        }
    };
    started(worker.killer());
    let deadline = Instant::now() + timeout;
    let listed = loop {
        match worker.next_reply(deadline, "list the devices") {
            Ok(Reply::Devices(devices)) => break Ok(devices),
            Ok(Reply::Error { message, .. }) => break Err(anyhow!(message)),
            Ok(_) => {}
            Err(error) => break Err(error),
        }
    };
    worker.stop_then(reaped, stuck);
    listed
}

/// What waits for a stopped worker's process to be gone.
type Reaped = Box<dyn FnOnce() + Send>;

/// Whether a stopped worker's process is still being reaped, and what
/// follows once it is.
#[derive(Default)]
struct Reaping {
    /// Its process id while a thread of its own waits for it to end.
    pending: Option<u32>,
    /// Told, in turn, once that thread sees it end.
    after: Vec<Reaped>,
}

impl Reaping {
    /// The process has ended: whatever waited for it, taken out (to be
    /// run with no lock held).
    fn reaped(reaping: &Mutex<Self>) -> Vec<Reaped> {
        let mut reaping = reaping.lock().unwrap_or_else(PoisonError::into_inner);
        reaping.pending = None;
        std::mem::take(&mut reaping.after)
    }
}

/// A running worker with its model loaded, for the server. Dropping it
/// kills the worker, which frees the model. Once stopped (killed at a
/// deadline, or ended), it can't be used again.
pub struct WorkerProcess {
    /// `None` once stopped; shared with its [`Killer`]s.
    child: Arc<Mutex<Option<Child>>>,
    /// Once stopped, whether its process is still being reaped; shared
    /// with the thread that waits for it.
    reaping: Arc<Mutex<Reaping>>,
    /// `None` once stopped, and while a run's audio is being written.
    stdin: Option<ChildStdin>,
    replies: mpsc::Receiver<Reply>,
    next_id: u64,
    devices: Vec<EngineDevice>,
    loaded: Loaded,
}

impl WorkerProcess {
    /// Start a worker as `program` (see [`this_program`]) for the bundle in
    /// `native` and the model at `model` on `device`, with the language
    /// identification model at `langid` once it is there;
    /// [`Self::wait_loaded`] waits for the model to load (and
    /// [`Self::killer`] can stop it meanwhile).
    pub fn launch_model(
        mut program: Command,
        native: &Path,
        model: &Path,
        device: &Device,
        langid: Option<&Path>,
    ) -> Result<Self> {
        let args = WorkerArgs {
            native: native.to_path_buf(),
            model: model.to_path_buf(),
            device: device.clone(),
            threads: match device {
                Device::Cpu(Some(threads)) => *threads,
                _ => 0,
            },
            langid: langid.map(Path::to_path_buf),
        };
        program.args(args.to_args());
        Self::launch(program)
    }

    #[cfg(all(test, unix))]
    fn start(command: Command, timeout: Duration) -> Result<Self> {
        let mut worker = Self::launch(command)?;
        worker.wait_loaded(timeout)?;
        Ok(worker)
    }

    /// Wait up to `timeout` for the model to load; a worker that fails to
    /// load it, or doesn't in time, is stopped.
    pub fn wait_loaded(&mut self, timeout: Duration) -> Result<()> {
        let worker = self;
        let deadline = Instant::now() + timeout;
        loop {
            match worker.next_reply(deadline, "load the model")? {
                Reply::Devices(devices) => worker.devices = devices,
                Reply::Loaded {
                    backend,
                    device,
                    ms,
                    warmup_ms,
                    fallback,
                    languages,
                    langid,
                } => {
                    worker.loaded = Loaded {
                        backend,
                        device,
                        ms,
                        warmup_ms,
                        fallback,
                        languages,
                        langid,
                    };
                    return Ok(());
                }
                Reply::Error { message, .. } => {
                    worker.stop();
                    bail!(message);
                }
                Reply::Rejected { message, .. } => {
                    eprintln!("dictation worker: rejected a request: {message}");
                }
                Reply::Text { .. } => {}
            }
        }
    }

    /// Start `command` as a worker, its replies read on a thread of their
    /// own.
    fn launch(mut command: Command) -> Result<Self> {
        // Its complaints, and the engine's warnings, go to the server's log.
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        let mut child = command
            .spawn()
            .context("could not start the dictation worker")?;
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            let _ = child.kill();
            let _ = child.wait();
            bail!("the dictation worker has no pipes");
        };
        let (sender, replies) = mpsc::channel();
        let worker = Self {
            child: Arc::new(Mutex::new(Some(child))),
            reaping: Arc::default(),
            stdin: Some(stdin),
            replies,
            next_id: 0,
            devices: Vec::new(),
            loaded: Loaded::default(),
        };
        std::thread::Builder::new()
            .name("dictation-worker".into())
            .spawn(move || {
                read_replies(
                    BufReader::new(stdout),
                    MAX_REPLY_LINE,
                    &sender,
                    cfg!(windows),
                )
            })
            .context("could not read the dictation worker")?;
        Ok(worker)
    }

    /// Whether it stopped (it ended, or was killed at a deadline): it
    /// can't be used again.
    pub fn stopped(&self) -> bool {
        self.child().is_none()
    }

    /// How it ended, if it has (crashed, or killed by someone else, while
    /// idle): it is stopped then, and reaped by this look. `None` while it
    /// runs. It never waits (and kills only one that can't be waited for),
    /// so it may be asked under a lock.
    pub fn ended(&mut self) -> Option<String> {
        let mut slot = self.child();
        let how = match slot.as_mut() {
            None => return Some("stopped before".into()),
            Some(child) => match child.try_wait() {
                Ok(None) => return None,
                Ok(Some(status)) => status.to_string(),
                // It can't be waited for: killed, in case it still runs,
                // and let go (nothing is left to reap).
                Err(error) => {
                    let _ = child.kill();
                    error.to_string()
                }
            },
        };
        *slot = None;
        drop(slot);
        self.stdin = None;
        Some(how)
    }

    /// What kills it from another thread, even while it loads.
    pub fn killer(&self) -> Killer {
        Killer(self.child.clone())
    }

    fn child(&self) -> std::sync::MutexGuard<'_, Option<Child>> {
        self.child.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The devices the engine found.
    pub fn devices(&self) -> &[EngineDevice] {
        &self.devices
    }

    /// Where the model was loaded, and how long it took.
    pub fn loaded(&self) -> &Loaded {
        &self.loaded
    }

    /// The text spoken in `pcm` (16 kHz mono), in `language` or (detecting
    /// it) one of `preferred` the worker chooses (with the identification
    /// model at `langid`, for a worker started without it), else the one
    /// the model detects, in `style` where the model supports it, waiting
    /// at most `timeout` for the audio to be taken and answered. A worker
    /// that doesn't make it in time is killed; it can't be used again.
    pub fn transcribe(
        &mut self,
        pcm: &[f32],
        language: Option<&str>,
        preferred: &[String],
        langid: Option<&Path>,
        style: Style,
        timeout: Duration,
    ) -> Result<Transcript> {
        if pcm.is_empty() {
            bail!("no audio to transcribe");
        }
        if pcm.len() > MAX_SAMPLES {
            bail!("at most {} minutes of audio", MAX_SAMPLES / 16_000 / 60);
        }
        let Some(mut stdin) = self.stdin.take() else {
            bail!("the dictation worker has stopped");
        };
        self.next_id += 1;
        let id = self.next_id;
        let deadline = Instant::now() + timeout;
        // Written from its own thread, so a worker that stops reading can't
        // hold this past the deadline; killing it ends the write.
        let run = encode_run(id, language, preferred, langid, style, pcm);
        let (wrote, written) = mpsc::channel();
        let writer = std::thread::Builder::new()
            .name("dictation-audio".into())
            .spawn(move || {
                let result = stdin.write_all(&run).and_then(|()| stdin.flush());
                let _ = wrote.send((stdin, result));
            });
        if let Err(error) = writer {
            self.stop();
            bail!("could not send the audio to the dictation worker: {error}");
        }
        let answer = loop {
            match self.next_reply(deadline, "transcribe")? {
                Reply::Text {
                    id: answered,
                    text,
                    ms,
                    language,
                    langid,
                } if answered == id => {
                    break Ok(Transcript {
                        text,
                        ms,
                        language,
                        langid,
                    });
                }
                Reply::Error {
                    id: Some(answered),
                    message,
                    backend,
                } if answered == id => {
                    break Err(if backend {
                        anyhow::Error::new(BackendFailure(message))
                    } else {
                        anyhow!(message)
                    });
                }
                Reply::Rejected {
                    id: Some(answered),
                    message,
                } if answered == id => break Err(anyhow!(message)),
                // The worker's own failure; it is ending.
                Reply::Error {
                    id: None, message, ..
                } => {
                    self.stop();
                    bail!(message);
                }
                // Not about this run, and the worker reads on.
                Reply::Rejected { message, .. } => {
                    eprintln!("dictation worker: rejected a request: {message}");
                }
                Reply::Devices(devices) => self.devices = devices,
                Reply::Loaded { .. } | Reply::Text { .. } | Reply::Error { .. } => {}
            }
        };
        // It answered, so it took the whole run: the writer is done or about
        // to be, and hands stdin back for the next one.
        let left = deadline.saturating_duration_since(Instant::now());
        match written.recv_timeout(left.max(Duration::from_millis(100))) {
            Ok((stdin, Ok(()))) => self.stdin = Some(stdin),
            Ok((_, Err(error))) => {
                self.stop();
                bail!("could not send the audio to the dictation worker: {error}");
            }
            Err(_) => {
                self.stop();
                bail!("the dictation worker answered before it took the audio");
            }
        }
        answer
    }

    fn next_reply(&mut self, deadline: Instant, doing: &str) -> Result<Reply> {
        let left = deadline.saturating_duration_since(Instant::now());
        match self.replies.recv_timeout(left) {
            Ok(reply) => Ok(reply),
            Err(RecvTimeoutError::Timeout) => {
                self.stop();
                bail!("the dictation worker did not {doing} in time")
            }
            Err(RecvTimeoutError::Disconnected) => {
                let ended = self.stop();
                bail!("the dictation worker ended ({ended}) before it could {doing}")
            }
        }
    }

    /// Kill the worker, if it still runs, reap it, and say how it ended.
    /// One that hasn't ended [`REAP_WAIT`] after the kill (stuck in a
    /// driver) is left to a thread that waits for it.
    pub fn stop(&mut self) -> String {
        self.stop_then(|| {}, |_| {})
    }

    /// [`Self::stop`], then `reaped` once the worker is gone.
    #[cfg(all(test, unix))]
    pub fn stop_and(&mut self, reaped: impl FnOnce() + Send + 'static) -> String {
        self.stop_then(reaped, |_| {})
    }

    /// [`Self::stop`], then `reaped` once the worker is gone: at once when
    /// it ends in time, or was stopped and reaped before; else from the
    /// thread that waits for it, after whatever an earlier stop left
    /// there, however that stop was asked for (a run's deadline, a pipe
    /// that closed, an error reply). A worker not gone yet is told to
    /// `stuck` (with its process id) before this returns, and before
    /// `reaped` runs.
    pub fn stop_then(
        &mut self,
        reaped: impl FnOnce() + Send + 'static,
        stuck: impl FnOnce(u32),
    ) -> String {
        self.stdin = None;
        let Some(mut child) = self.child().take() else {
            let mut reaping = self.reaping.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(pid) = reaping.pending else {
                drop(reaping);
                reaped();
                return "stopped before".into();
            };
            // Under this lock: the thread can't tell `reaped` before
            // `stuck` was told.
            stuck(pid);
            reaping.after.push(Box::new(reaped));
            return "still ending after it was killed".into();
        };
        let _ = child.kill();
        let until = Instant::now() + REAP_WAIT;
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    reaped();
                    return status.to_string();
                }
                Ok(None) if Instant::now() < until => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Ok(None) => {
                    let pid = child.id();
                    {
                        let mut reaping =
                            self.reaping.lock().unwrap_or_else(PoisonError::into_inner);
                        reaping.pending = Some(pid);
                        stuck(pid);
                        reaping.after.push(Box::new(reaped));
                    }
                    let reaping = self.reaping.clone();
                    let reaper = std::thread::Builder::new()
                        .name("dictation-reaper".into())
                        .spawn(move || {
                            let _ = child.wait();
                            for reaped in Reaping::reaped(&reaping) {
                                reaped();
                            }
                        });
                    if let Err(error) = reaper {
                        // Nobody can wait for it: let the next worker start.
                        eprintln!("dictation worker: could not wait for process {pid}: {error}");
                        for reaped in Reaping::reaped(&self.reaping) {
                            reaped();
                        }
                    }
                    return "still ending after it was killed".into();
                }
                Err(error) => {
                    reaped();
                    return error.to_string();
                }
            }
        }
    }
}

/// Read the worker's replies from `stdout` into `sender` until it ends or
/// nobody listens. A line that isn't a reply (not UTF-8, cut short, a
/// driver talking, longer than `limit`) is logged and skipped; with
/// `recover` (where native code shares the stream) a reply that starts
/// after other text on its line is still taken.
fn read_replies(mut stdout: impl BufRead, limit: u64, sender: &mpsc::Sender<Reply>, recover: bool) {
    let mut line = Vec::new();
    loop {
        line.clear();
        match stdout.by_ref().take(limit).read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        if line.last() != Some(&b'\n') && line.len() as u64 == limit {
            eprintln!("dictation worker: skipped a line longer than {limit} bytes");
            loop {
                line.clear();
                match stdout.by_ref().take(limit).read_until(b'\n', &mut line) {
                    Ok(0) | Err(_) => return,
                    Ok(_) if line.last() == Some(&b'\n') => break,
                    Ok(_) => {}
                }
            }
            continue;
        }
        let text = String::from_utf8_lossy(&line);
        let decoded = decode_reply(&text).or_else(|error| {
            if !recover {
                return Err(error);
            }
            // The reply runs to the end of the line: tried from each `{`.
            text.match_indices('{')
                .find_map(|(at, _)| decode_reply(&text[at..]).ok())
                .ok_or(error)
        });
        match decoded {
            Ok(reply) => {
                if sender.send(reply).is_err() {
                    return;
                }
            }
            Err(_) => {
                let junk = text.trim();
                if !junk.is_empty() {
                    eprintln!("dictation worker: {junk}");
                }
            }
        }
    }
}

impl Drop for WorkerProcess {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    fn device(id: &str, index: i32, device_type: DeviceType, memory_total: u64) -> EngineDevice {
        EngineDevice {
            id: id.into(),
            index,
            name: format!("Device{index}"),
            description: format!("Device number {index}"),
            kind: match device_type {
                DeviceType::Cpu => "cpu".into(),
                DeviceType::Accel => "accel".into(),
                _ => "vulkan".into(),
            },
            device_type,
            memory_total,
        }
    }

    fn json_line(line: &str) -> Value {
        assert!(line.ends_with('\n'), "{line:?} is one line");
        assert_eq!(line.matches('\n').count(), 1, "{line:?} is one line");
        serde_json::from_str(line.trim_end()).unwrap()
    }

    #[test]
    fn a_run_is_a_header_line_followed_by_little_endian_f32() {
        let bytes = encode_run(7, Some("es"), &[], None, Style::Verbatim, &[0.5, -1.0]);
        let newline = bytes.iter().position(|&b| b == b'\n').unwrap();
        let header = std::str::from_utf8(&bytes[..=newline]).unwrap();
        assert_eq!(
            json_line(header),
            json!({"type": "run", "id": 7, "samples": 2, "language": "es"})
        );
        let mut audio = Vec::new();
        audio.extend_from_slice(&0.5f32.to_le_bytes());
        audio.extend_from_slice(&(-1.0f32).to_le_bytes());
        assert_eq!(&bytes[newline + 1..], audio.as_slice());

        let mut input = io::Cursor::new(bytes);
        assert_eq!(
            read_request(&mut input).unwrap(),
            Next::Run {
                id: 7,
                language: Some("es".into()),
                style: Style::Verbatim,
                preferred: Vec::new(),
                pcm: vec![0.5, -1.0],
                langid: None,
            }
        );
        assert_eq!(read_request(&mut input).unwrap(), Next::End);
    }

    /// A run says the style; verbatim, the default, is left out of the
    /// header, and a header without one reads as verbatim.
    #[test]
    fn a_run_carries_its_style() {
        let bytes = encode_run(2, None, &[], None, Style::Clean, &[0.25]);
        let newline = bytes.iter().position(|&b| b == b'\n').unwrap();
        let header = std::str::from_utf8(&bytes[..=newline]).unwrap();
        assert_eq!(
            json_line(header),
            json!({"type": "run", "id": 2, "samples": 1, "language": null, "style": "clean"})
        );
        assert_eq!(
            read_request(&mut io::Cursor::new(bytes)).unwrap(),
            Next::Run {
                id: 2,
                language: None,
                style: Style::Clean,
                preferred: Vec::new(),
                pcm: vec![0.25],
                langid: None,
            }
        );
        let verbatim = encode_run(3, None, &[], None, Style::Verbatim, &[0.5]);
        assert!(!String::from_utf8_lossy(&verbatim).contains("style"));
        assert_eq!(
            decode_request(r#"{"type":"run","id":1,"samples":5,"style":"verbatim"}"#),
            Ok(Request::Run {
                id: 1,
                samples: 5,
                language: None,
                style: Style::Verbatim,
                preferred: Vec::new(),
                langid: None,
            })
        );
        assert_eq!(
            decode_request(r#"{"type":"run","id":1,"samples":5,"style":"loud"}"#),
            Err("style must be verbatim or clean".to_string())
        );
    }

    #[test]
    fn runs_and_device_requests_follow_each_other_on_one_stream() {
        let mut stream = encode_run(1, None, &[], None, Style::Verbatim, &[0.25]);
        stream.extend_from_slice(encode_request(&Request::Devices).as_bytes());
        stream.extend_from_slice(&encode_run(
            2,
            None,
            &[],
            None,
            Style::Verbatim,
            &[0.0, 0.0, 1.0],
        ));
        let mut input = io::Cursor::new(stream);
        assert_eq!(
            read_request(&mut input).unwrap(),
            Next::Run {
                id: 1,
                language: None,
                style: Style::Verbatim,
                preferred: Vec::new(),
                pcm: vec![0.25],
                langid: None,
            }
        );
        assert_eq!(read_request(&mut input).unwrap(), Next::Devices);
        assert_eq!(
            read_request(&mut input).unwrap(),
            Next::Run {
                id: 2,
                language: None,
                style: Style::Verbatim,
                preferred: Vec::new(),
                pcm: vec![0.0, 0.0, 1.0],
                langid: None,
            }
        );
        assert_eq!(read_request(&mut input).unwrap(), Next::End);
    }

    #[test]
    fn requests_encode_and_decode() {
        let run = Request::Run {
            id: 3,
            samples: 16_000,
            language: None,
            style: Style::Verbatim,
            preferred: Vec::new(),
            langid: None,
        };
        let line = encode_request(&run);
        assert_eq!(
            json_line(&line),
            json!({"type": "run", "id": 3, "samples": 16_000, "language": null})
        );
        assert_eq!(decode_request(&line), Ok(run));
        assert_eq!(
            json_line(&encode_request(&Request::Devices)),
            json!({"type": "devices"})
        );
        assert_eq!(
            decode_request(r#"{"type":"devices"}"#),
            Ok(Request::Devices)
        );
        // An empty language detects it, as null does.
        assert_eq!(
            decode_request(r#"{"type":"run","id":1,"samples":5,"language":""}"#),
            Ok(Request::Run {
                id: 1,
                samples: 5,
                language: None,
                style: Style::Verbatim,
                preferred: Vec::new(),
                langid: None,
            })
        );
    }

    #[test]
    fn malformed_requests_are_refused() {
        for (line, message) in [
            ("not json", "a request must be a JSON object"),
            ("[1]", "a request must be a JSON object"),
            (r#"{"id":1}"#, "unknown request type"),
            (r#"{"type":"dance"}"#, "unknown request type \"dance\""),
            (r#"{"type":"run","samples":3}"#, "a run needs a numeric id"),
            (
                r#"{"type":"run","id":-1,"samples":3}"#,
                "a run needs a numeric id",
            ),
            (
                r#"{"type":"run","id":1}"#,
                "a run needs its number of samples",
            ),
            (
                r#"{"type":"run","id":1,"samples":3,"language":5}"#,
                "language must be a string or null",
            ),
        ] {
            assert_eq!(decode_request(line), Err(message.to_string()), "{line}");
        }
    }

    #[test]
    fn a_bad_line_is_rejected_and_reading_goes_on() {
        let mut stream = b"{ broken\n".to_vec();
        stream.extend_from_slice(b"{\"type\":\"run\",\"id\":4,\"samples\":0}\n");
        stream.extend_from_slice(b"\xff\xfe\n");
        stream.extend_from_slice(encode_request(&Request::Devices).as_bytes());
        let mut input = io::Cursor::new(stream);
        assert_eq!(
            read_request(&mut input).unwrap(),
            Next::Rejected {
                id: None,
                message: "a request must be a JSON object".into(),
            }
        );
        // No audio follows an empty run, so the stream stays in step.
        assert_eq!(
            read_request(&mut input).unwrap(),
            Next::Rejected {
                id: Some(4),
                message: "a run needs at least one sample".into(),
            }
        );
        assert_eq!(
            read_request(&mut input).unwrap(),
            Next::Rejected {
                id: None,
                message: "a request must be a JSON object".into(),
            }
        );
        assert_eq!(read_request(&mut input).unwrap(), Next::Devices);
    }

    #[test]
    fn audio_cut_short_or_too_long_ends_the_stream() {
        let mut short = encode_run(1, None, &[], None, Style::Verbatim, &[0.1, 0.2]);
        short.truncate(short.len() - 3);
        let error = read_request(&mut io::Cursor::new(short)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);

        let huge = format!(
            "{{\"type\":\"run\",\"id\":1,\"samples\":{}}}\n",
            MAX_SAMPLES + 1
        );
        let error = read_request(&mut io::Cursor::new(huge)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(error.to_string(), "a run carries at most 28800000 samples");

        // A header line with no end is not read forever.
        let endless = vec![b'x'; 128 * 1024];
        let error = read_request(&mut io::Cursor::new(endless)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn replies_encode_and_decode() {
        let gpu = device("8f1c-uuid", 1, DeviceType::Gpu, 8 << 30);
        for (reply, expected) in [
            (
                Reply::Loaded {
                    backend: "vulkan".into(),
                    device: "AMD Radeon RX 7800 XT".into(),
                    ms: 812,
                    warmup_ms: 95,
                    fallback: None,
                    languages: Vec::new(),
                    langid: None,
                },
                json!({"type": "loaded", "backend": "vulkan", "device": "AMD Radeon RX 7800 XT", "ms": 812, "warmupMs": 95}),
            ),
            (
                Reply::Loaded {
                    backend: "CPU".into(),
                    device: "Ryzen".into(),
                    ms: 300,
                    warmup_ms: 120,
                    fallback: Some("could not load the model: backend failure".into()),
                    languages: Vec::new(),
                    langid: None,
                },
                json!({
                    "type": "loaded", "backend": "CPU", "device": "Ryzen", "ms": 300,
                    "warmupMs": 120, "fallback": "cpu",
                    "reason": "could not load the model: backend failure",
                }),
            ),
            (
                Reply::Rejected {
                    id: Some(4),
                    message: "a run needs at least one sample".into(),
                },
                json!({"type": "rejected", "id": 4, "message": "a run needs at least one sample"}),
            ),
            (
                Reply::Rejected {
                    id: None,
                    message: "a request must be a JSON object".into(),
                },
                json!({"type": "rejected", "id": null, "message": "a request must be a JSON object"}),
            ),
            (
                Reply::Text {
                    id: 9,
                    text: "hola\nmundo".into(),
                    ms: 140,
                    language: None,
                    langid: None,
                },
                json!({"type": "text", "id": 9, "text": "hola\nmundo", "ms": 140}),
            ),
            (
                Reply::Error {
                    id: Some(9),
                    message: "out of memory".into(),
                    backend: false,
                },
                json!({"type": "error", "id": 9, "message": "out of memory"}),
            ),
            (
                Reply::Error {
                    id: Some(9),
                    message: "vulkan: device lost".into(),
                    backend: true,
                },
                json!({"type": "error", "id": 9, "message": "vulkan: device lost", "backend": true}),
            ),
            (
                Reply::Error {
                    id: None,
                    message: "no model".into(),
                    backend: false,
                },
                json!({"type": "error", "id": null, "message": "no model"}),
            ),
            (
                Reply::Devices(vec![EngineDevice {
                    index: 0,
                    ..gpu.clone()
                }]),
                json!({"type": "devices", "devices": [{
                    "id": "8f1c-uuid", "name": "Device1", "description": "Device number 1",
                    "kind": "vulkan", "type": "gpu", "memoryTotal": 8u64 << 30,
                }]}),
            ),
        ] {
            let line = encode_reply(&reply);
            assert_eq!(json_line(&line), expected);
            assert_eq!(decode_reply(&line), Ok(reply));
        }
    }

    #[test]
    fn malformed_replies_are_refused() {
        for (line, message) in [
            ("", "a reply must be a JSON object"),
            (
                r#"{"type":"text","id":1,"ms":2}"#,
                "a text reply needs id, text and ms",
            ),
            (
                r#"{"type":"loaded","backend":"cpu"}"#,
                "a loaded reply needs backend, device, ms and warmupMs",
            ),
            (
                r#"{"type":"loaded","backend":"cpu","device":"d","ms":1}"#,
                "a loaded reply needs backend, device, ms and warmupMs",
            ),
            (
                r#"{"type":"loaded","backend":"cpu","device":"d","ms":1,"warmupMs":1,"fallback":"cpu"}"#,
                "a loaded reply with a fallback needs its reason",
            ),
            (
                r#"{"type":"loaded","backend":"cpu","device":"d","ms":1,"warmupMs":1,"fallback":"tpu","reason":"r"}"#,
                "a loaded reply can only fall back to cpu",
            ),
            (
                r#"{"type":"rejected","id":null}"#,
                "a rejected reply needs a message",
            ),
            (
                r#"{"type":"error","id":1}"#,
                "an error reply needs a message",
            ),
            (
                r#"{"type":"devices","devices":[{"id":"x"}]}"#,
                "a device needs id, name, description, kind, type and memoryTotal",
            ),
            (r#"{"type":"huh"}"#, "unknown reply type \"huh\""),
        ] {
            assert_eq!(decode_reply(line), Err(message.to_string()), "{line}");
        }
    }

    #[test]
    fn auto_prefers_the_discrete_gpu_with_most_memory() {
        let devices = [
            device("cpu", 0, DeviceType::Cpu, 64 << 30),
            device("igpu", 1, DeviceType::Igpu, 16 << 30),
            device("small", 2, DeviceType::Gpu, 4 << 30),
            device("big", 3, DeviceType::Gpu, 12 << 30),
            device("big-too", 4, DeviceType::Gpu, 12 << 30),
        ];
        // Equal memory keeps the engine's order.
        assert_eq!(
            choose_device(&devices, &Device::Auto),
            Ok(Placement::Gpu(&devices[3]))
        );
    }

    #[test]
    fn auto_falls_back_to_an_integrated_gpu_then_the_cpu() {
        let devices = [
            device("cpu", 0, DeviceType::Cpu, 64 << 30),
            device("blas", 1, DeviceType::Accel, 0),
            device("igpu", 2, DeviceType::Igpu, 2 << 30),
        ];
        assert_eq!(
            choose_device(&devices, &Device::Auto),
            Ok(Placement::Gpu(&devices[2]))
        );
        assert_eq!(
            choose_device(&devices[..2], &Device::Auto),
            Ok(Placement::Cpu)
        );
        assert_eq!(choose_device(&[], &Device::Auto), Ok(Placement::Cpu));
    }

    #[test]
    fn a_chosen_gpu_must_be_there() {
        let devices = [
            device("cpu", 0, DeviceType::Cpu, 64 << 30),
            device("big", 1, DeviceType::Gpu, 12 << 30),
            device("igpu", 2, DeviceType::Igpu, 2 << 30),
        ];
        assert_eq!(
            choose_device(&devices, &Device::Gpu("igpu".into())),
            Ok(Placement::Gpu(&devices[2]))
        );
        assert_eq!(
            choose_device(&devices, &Device::Gpu("gone".into())),
            Err("the GPU gone is not available; choose another device".to_string())
        );
        // The CPU is not a GPU, even when asked for by its id.
        assert_eq!(
            choose_device(&devices, &Device::Gpu("cpu".into())),
            Err("the GPU cpu is not available; choose another device".to_string())
        );
    }

    #[test]
    fn cpu_runs_on_the_cpu_whatever_gpus_there_are() {
        let devices = [
            device("cpu", 0, DeviceType::Cpu, 64 << 30),
            device("big", 1, DeviceType::Gpu, 12 << 30),
        ];
        assert_eq!(
            choose_device(&devices, &Device::Cpu(None)),
            Ok(Placement::Cpu)
        );
        assert_eq!(
            choose_device(&devices, &Device::Cpu(Some(4))),
            Ok(Placement::Cpu)
        );
    }

    #[test]
    fn worker_arguments_round_trip() {
        for device in [
            Device::Auto,
            Device::Gpu("8f1c-uuid".into()),
            Device::Cpu(Some(6)),
        ] {
            let args = WorkerArgs {
                native: "/state/dictation/native-0.6.0-cpu-vulkan".into(),
                model: "/state/dictation/models/whisper base.gguf".into(),
                device,
                threads: 6,
                langid: None,
            };
            let line: Vec<String> = args
                .to_args()
                .into_iter()
                .map(|arg| arg.into_string().unwrap())
                .collect();
            assert_eq!(line[0], "dictation-worker");
            assert_eq!(WorkerArgs::parse(&line[1..]), Ok(args));
        }
    }

    #[test]
    fn bad_worker_arguments_are_refused() {
        let strings = |args: &[&str]| args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>();
        assert_eq!(
            WorkerArgs::parse(&strings(&["--native", "/n"])),
            Err(USAGE.to_string())
        );
        assert_eq!(
            WorkerArgs::parse(&strings(&["--native"])),
            Err("--native needs a value".to_string())
        );
        assert_eq!(
            WorkerArgs::parse(&strings(&[
                "--native",
                "/n",
                "--model",
                "/m",
                "--threads",
                "-1"
            ])),
            Err("--threads must be a number from 0 to 65535".to_string())
        );
        assert_eq!(
            WorkerArgs::parse(&strings(&[
                "--native",
                "/n",
                "--model",
                "/m",
                "--device",
                r#"{"kind":"tpu"}"#
            ])),
            Err("device kind must be auto, gpu or cpu".to_string())
        );
        assert!(
            WorkerArgs::parse(&strings(&["--verbose", "1"]))
                .unwrap_err()
                .starts_with("unknown option \"--verbose\"")
        );
    }

    #[test]
    fn the_worker_answers_each_request_in_turn() {
        let devices = vec![device("cpu", 0, DeviceType::Cpu, 1 << 30)];
        let mut stream = encode_run(1, Some("es"), &[], None, Style::Verbatim, &[0.5, 0.5]);
        stream.extend_from_slice(b"nonsense\n");
        stream.extend_from_slice(encode_request(&Request::Devices).as_bytes());
        stream.extend_from_slice(&encode_run(2, None, &[], None, Style::Verbatim, &[0.0]));
        let mut output = Vec::new();
        let mut heard = Vec::new();
        answer(
            &mut io::Cursor::new(stream),
            &mut output,
            &devices,
            |asked| {
                let (pcm, language) = (asked.pcm, asked.language);
                heard.push((pcm.to_vec(), language.map(String::from)));
                match language {
                    Some(language) => {
                        Ok(said(&format!("{} samples in {language}", pcm.len()), None))
                    }
                    None => Err(ffi::Failure {
                        backend: false,
                        error: anyhow!("the model stopped"),
                    }),
                }
            },
        )
        .unwrap();
        assert_eq!(
            heard,
            vec![(vec![0.5, 0.5], Some("es".into())), (vec![0.0], None)]
        );
        let replies: Vec<Reply> = String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|line| decode_reply(line).unwrap())
            .collect();
        let [
            Reply::Text { id: 1, text, .. },
            Reply::Rejected {
                id: None,
                message: rejected,
            },
            Reply::Devices(listed),
            Reply::Error {
                id: Some(2),
                message: failed,
                backend: false,
            },
        ] = replies.as_slice()
        else {
            panic!("unexpected replies: {replies:?}");
        };
        assert_eq!(text, "2 samples in es");
        assert_eq!(rejected, "a request must be a JSON object");
        assert_eq!(listed, &devices);
        assert_eq!(failed, "the model stopped");
    }

    /// A run the GPU's backend failed says so in its error, so the server
    /// can load the model on the CPU; any other failed run doesn't.
    #[test]
    fn a_run_the_gpu_backend_failed_is_answered_as_such() {
        let mut stream = encode_run(1, None, &[], None, Style::Verbatim, &[0.5]);
        stream.extend_from_slice(&encode_run(2, None, &[], None, Style::Verbatim, &[0.5]));
        let mut output = Vec::new();
        let mut runs = 0;
        answer(&mut io::Cursor::new(stream), &mut output, &[], |_| {
            runs += 1;
            Err(ffi::Failure {
                backend: runs == 1,
                error: anyhow!("vulkan: device lost"),
            })
        })
        .unwrap();
        let lines: Vec<Value> = String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(
            lines,
            vec![
                json!({"type": "error", "id": 1, "message": "vulkan: device lost", "backend": true}),
                json!({"type": "error", "id": 2, "message": "vulkan: device lost"}),
            ]
        );
    }

    #[test]
    fn a_broken_stream_stops_the_worker() {
        let mut stream = encode_run(1, None, &[], None, Style::Verbatim, &[0.5, 0.5]);
        stream.truncate(stream.len() - 1);
        let error = answer(&mut io::Cursor::new(stream), &mut Vec::new(), &[], |_| {
            Ok(said("", None))
        })
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
    }

    /// A stand-in worker: a shell script speaking the protocol.
    #[cfg(unix)]
    fn script(text: &str) -> Command {
        let mut command = Command::new("sh");
        command.args(["-c", text]);
        command
    }

    #[cfg(unix)]
    #[test]
    fn the_client_waits_for_the_model_then_transcribes() {
        let mut worker = WorkerProcess::start(
            script(
                r#"printf '%s\n' '{"type":"devices","devices":[{"id":"cpu:0","name":"CPU","description":"Test CPU","kind":"cpu","type":"cpu","memoryTotal":0}]}' 'a driver talking' '{"type":"loaded","backend":"cpu","device":"Test CPU","ms":5,"warmupMs":2}'
IFS= read -r header
head -c 8 >/dev/null
printf '%s\n' '{"type":"text","id":1,"text":"hola","ms":3}'"#,
            ),
            Duration::from_secs(10),
        )
        .unwrap();
        assert_eq!(
            worker.loaded(),
            &Loaded {
                backend: "cpu".into(),
                device: "Test CPU".into(),
                ms: 5,
                warmup_ms: 2,
                fallback: None,
                languages: Vec::new(),
                langid: None,
            }
        );
        assert_eq!(worker.devices().len(), 1);
        assert_eq!(worker.devices()[0].description, "Test CPU");
        assert_eq!(
            worker
                .transcribe(
                    &[0.1, 0.2],
                    Some("es"),
                    &[],
                    None,
                    Style::Verbatim,
                    Duration::from_secs(10)
                )
                .unwrap(),
            Transcript {
                text: "hola".into(),
                ms: 3,
                language: None,
                langid: None,
            }
        );
        // The script is done: the next run finds it gone.
        let error = worker
            .transcribe(
                &[0.1],
                None,
                &[],
                None,
                Style::Verbatim,
                Duration::from_secs(10),
            )
            .unwrap_err();
        assert!(
            format!("{error:#}").contains("the dictation worker")
                && !format!("{error:#}").contains("in time"),
            "{error:#}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_client_says_why_the_model_did_not_load() {
        let error = WorkerProcess::start(
            script(
                r#"printf '%s\n' '{"type":"error","id":null,"message":"could not load the model /m: file not found"}'; exit 1"#,
            ),
            Duration::from_secs(10),
        )
        .err()
        .unwrap();
        assert_eq!(
            format!("{error:#}"),
            "could not load the model /m: file not found"
        );

        let error = WorkerProcess::start(script("exit 3"), Duration::from_secs(10))
            .err()
            .unwrap();
        assert_eq!(
            format!("{error:#}"),
            "the dictation worker ended (exit status: 3) before it could load the model"
        );

        let error = WorkerProcess::start(script("exec sleep 30"), Duration::from_millis(200))
            .err()
            .unwrap();
        assert_eq!(
            format!("{error:#}"),
            "the dictation worker did not load the model in time"
        );
    }

    /// Lines that aren't replies are skipped, whatever they hold, and the
    /// replies around them still arrive in order.
    #[test]
    fn the_client_reads_replies_through_junk() {
        let text = |id: u64| Reply::Text {
            id,
            text: "hola".into(),
            ms: 1,
            language: None,
            langid: None,
        };
        let mut stdout = b"\xff\xfe not text\n{\"type\":\"text\"\n\n".to_vec();
        stdout.extend_from_slice(encode_reply(&text(1)).as_bytes());
        stdout.extend_from_slice(&[b'x'; 200]);
        stdout.push(b'\n');
        stdout.extend_from_slice(b"half {\"type\":");
        stdout.extend_from_slice(encode_reply(&text(2)).as_bytes());
        stdout.extend_from_slice(encode_reply(&text(3)).as_bytes());
        stdout.extend_from_slice(b"cut at the end");
        let (sender, receiver) = mpsc::channel();
        read_replies(io::Cursor::new(stdout), 64, &sender, false);
        drop(sender);
        // The 200 x's are past the limit; `text(2)` shares a line with junk.
        assert_eq!(receiver.iter().collect::<Vec<_>>(), vec![text(1), text(3)]);
    }

    fn load_error(backend: bool, message: &str) -> ffi::Failure {
        ffi::Failure {
            backend,
            error: anyhow!(message.to_string()),
        }
    }

    /// Where native code shares the protocol's stream (Windows), a reply
    /// printed right after a partial line is still found on it.
    #[test]
    fn a_reply_after_junk_on_its_line_is_recovered_where_asked() {
        let text = |id: u64| Reply::Text {
            id,
            text: "hola".into(),
            ms: 1,
            language: None,
            langid: None,
        };
        let mut stdout = b"ggml_vulkan: found 1 device".to_vec();
        stdout.extend_from_slice(encode_reply(&text(1)).as_bytes());
        stdout.extend_from_slice(b"half {\"type\": nothing\n");
        stdout.extend_from_slice(encode_reply(&text(2)).as_bytes());
        let read = |recover: bool| {
            let (sender, receiver) = mpsc::channel();
            read_replies(io::Cursor::new(stdout.clone()), 1024, &sender, recover);
            drop(sender);
            receiver.iter().collect::<Vec<_>>()
        };
        assert_eq!(read(true), vec![text(1), text(2)]);
        assert_eq!(read(false), vec![text(2)]);
    }

    /// A GPU whose backend fails gets one retry on the CPU, said in the
    /// result; other failures, or the CPU's own, are the answer.
    #[test]
    fn a_gpu_backend_failure_falls_back_to_the_cpu_once() {
        let mut asked = Vec::new();
        let (session, ready) = get_ready(
            Some(1),
            |gpu| {
                asked.push(gpu);
                match gpu {
                    Some(_) => Err(load_error(
                        true,
                        "could not load the model: backend failure",
                    )),
                    None => Ok("on the cpu"),
                }
            },
            |_| Ok(()),
        )
        .unwrap();
        assert_eq!(asked, vec![Some(1), None]);
        assert_eq!(session, "on the cpu");
        assert_eq!(
            ready.fallback.as_deref(),
            Some("could not load the model: backend failure")
        );

        for (gpu, failure) in [
            (Some(1), load_error(false, "out of memory")),
            (None, load_error(true, "backend failure")),
        ] {
            let mut asked = Vec::new();
            let mut failure = Some(failure);
            let error = get_ready(
                gpu,
                |gpu| {
                    asked.push(gpu);
                    Err::<(), _>(failure.take().expect("loaded once"))
                },
                |_| Ok(()),
            )
            .unwrap_err();
            assert_eq!(asked, vec![gpu]);
            assert!(!format!("{error:#}").is_empty());
        }

        let error = get_ready(
            Some(0),
            |gpu| Err::<(), _>(load_error(true, if gpu.is_some() { "gpu" } else { "cpu" })),
            |_| Ok(()),
        )
        .unwrap_err();
        assert_eq!(format!("{error:#}"), "gpu; on the CPU too: cpu");
    }

    /// A warm-up on a GPU that fails in its backend is a GPU that can't run
    /// the model: it is loaded once more on the CPU, said as a fallback.
    /// Any other warm-up failure, or one on the CPU, is only logged.
    #[test]
    fn a_gpu_warm_up_backend_failure_reloads_on_the_cpu_once() {
        let mut asked = Vec::new();
        let mut warmed = Vec::new();
        let (session, ready) = get_ready(
            Some(1),
            |gpu| {
                asked.push(gpu);
                Ok(gpu)
            },
            |session: &mut Option<i32>| {
                warmed.push(*session);
                match session {
                    Some(_) => Err(load_error(true, "vk::Queue::submit: ErrorDeviceLost")),
                    None => Ok(()),
                }
            },
        )
        .unwrap();
        assert_eq!(asked, vec![Some(1), None]);
        assert_eq!(warmed, vec![Some(1), None]);
        assert_eq!(session, None);
        assert_eq!(
            ready.fallback.as_deref(),
            Some("the warm-up run failed: vk::Queue::submit: ErrorDeviceLost")
        );

        for (gpu, backend) in [(Some(1), false), (None, true)] {
            let mut asked = Vec::new();
            let (_, ready) = get_ready(
                gpu,
                |gpu| {
                    asked.push(gpu);
                    Ok(())
                },
                |_| Err(load_error(backend, "no speech")),
            )
            .unwrap();
            assert_eq!(asked, vec![gpu], "{gpu:?} {backend}");
            assert_eq!(ready.fallback, None);
        }

        // Fallen back already at load: no second reload.
        let mut asked = Vec::new();
        let (_, ready) = get_ready(
            Some(0),
            |gpu| {
                asked.push(gpu);
                match gpu {
                    Some(_) => Err(load_error(true, "backend failure")),
                    None => Ok(()),
                }
            },
            |_| Err(load_error(true, "still no")),
        )
        .unwrap();
        assert_eq!(asked, vec![Some(0), None]);
        assert_eq!(ready.fallback.as_deref(), Some("backend failure"));
    }

    /// The warm-up runs once, after loading, and its time is told apart
    /// and counted in the whole; one that fails doesn't stop the worker.
    #[test]
    fn the_warm_up_is_run_once_and_reported() {
        let mut warmed = 0;
        let (_, ready) = get_ready(
            Some(0),
            |_| Ok(()),
            |_| {
                warmed += 1;
                std::thread::sleep(Duration::from_millis(30));
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(warmed, 1);
        assert!(ready.warmup_ms >= 30, "{ready:?}");
        assert!(ready.ms >= ready.warmup_ms, "{ready:?}");
        assert_eq!(ready.fallback, None);

        let (session, _) = get_ready(
            None,
            |_| Ok("loaded"),
            |_| Err(load_error(false, "no speech")),
        )
        .unwrap();
        assert_eq!(session, "loaded");
    }

    /// A run header whose sample count can't be read leaves the stream out
    /// of step (how much audio follows is unknown), so it ends it.
    #[test]
    fn a_run_header_that_cannot_be_read_ends_the_stream() {
        for (header, message) in [
            (
                r#"{"type":"run","id":1,"samples":1.5}"#,
                "a run needs its number of samples",
            ),
            (
                r#"{"type":"run","id":1,"samples":-3}"#,
                "a run needs its number of samples",
            ),
            (
                r#"{"type":"run","id":1}"#,
                "a run needs its number of samples",
            ),
            (
                r#"{"type":"run","id":-1,"samples":3}"#,
                "a run needs a numeric id",
            ),
        ] {
            let mut stream = format!("{header}\n").into_bytes();
            stream.extend_from_slice(&[0, 0, 0x80, 0x3f, b'\n']);
            stream.extend_from_slice(encode_request(&Request::Devices).as_bytes());
            let error = read_request(&mut io::Cursor::new(stream.clone())).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData, "{header}");
            assert_eq!(error.to_string(), message, "{header}");
            let mut output = Vec::new();
            let error = answer(&mut io::Cursor::new(stream), &mut output, &[], |_| -> Ran {
                panic!("nothing to transcribe")
            })
            .unwrap_err();
            assert_eq!(error.to_string(), message, "{header}");
            assert!(output.is_empty(), "{header}");
        }
    }

    /// A header promising the most audio, with none after it, is a broken
    /// stream, found without holding the whole run in memory first.
    #[test]
    fn a_header_promising_the_most_audio_with_none_is_an_early_end() {
        let header = format!("{{\"type\":\"run\",\"id\":1,\"samples\":{MAX_SAMPLES}}}\n");
        let error = read_request(&mut io::Cursor::new(header)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
    }

    #[test]
    fn a_line_of_the_longest_length_is_read() {
        let devices = r#"{"type":"devices"}"#;
        let pad = |width: usize| format!("{devices}{}\n", " ".repeat(width - devices.len()));
        let longest = pad(MAX_LINE as usize - 1);
        assert_eq!(longest.len() as u64, MAX_LINE);
        assert_eq!(
            read_request(&mut io::Cursor::new(longest)).unwrap(),
            Next::Devices
        );
        let too_long = pad(MAX_LINE as usize);
        let error = read_request(&mut io::Cursor::new(too_long)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(error.to_string(), "a request line is too long");
    }

    #[cfg(unix)]
    const LOADED: &str =
        r#"{"type":"loaded","backend":"cpu","device":"Test CPU","ms":5,"warmupMs":2}"#;

    /// Whether the process `pid` still exists, even as a zombie.
    #[cfg(unix)]
    fn exists(pid: u32) -> bool {
        Command::new("sh")
            .arg("-c")
            .arg(format!("kill -0 {pid} 2>/dev/null"))
            .status()
            .unwrap()
            .success()
    }

    #[cfg(unix)]
    fn pid(worker: &WorkerProcess) -> u32 {
        worker
            .child
            .lock()
            .unwrap()
            .as_ref()
            .expect("the worker runs")
            .id()
    }

    /// `transcribe` on another thread, so a hang fails the test instead of
    /// stalling it: its result, the worker, and how long it took.
    #[cfg(unix)]
    fn transcribe_within(
        mut worker: WorkerProcess,
        pcm: Vec<f32>,
        timeout: Duration,
    ) -> (Result<Transcript, String>, WorkerProcess, Duration) {
        let (sender, receiver) = mpsc::channel();
        let started = Instant::now();
        std::thread::spawn(move || {
            let result = worker
                .transcribe(&pcm, None, &[], None, Style::Verbatim, timeout)
                .map_err(|error| format!("{error:#}"));
            let _ = sender.send((result, worker));
        });
        let (result, worker) = receiver
            .recv_timeout(timeout + Duration::from_secs(5))
            .expect("transcribe did not give up in time");
        (result, worker, started.elapsed())
    }

    /// A worker that never answers is killed at the deadline, reaped, and
    /// not used again.
    #[cfg(unix)]
    #[test]
    fn a_silent_worker_is_killed_reaped_and_not_reused() {
        let worker = WorkerProcess::start(
            script(&format!(
                "printf '%s\\n' '{LOADED}'; exec cat 3>&1 >/dev/null"
            )),
            Duration::from_secs(10),
        )
        .unwrap();
        let pid = pid(&worker);
        assert!(exists(pid));
        let (result, mut worker, took) =
            transcribe_within(worker, vec![0.1; 4], Duration::from_millis(300));
        assert_eq!(
            result,
            Err("the dictation worker did not transcribe in time".into())
        );
        assert!(took < Duration::from_secs(3), "{took:?}");
        assert!(!exists(pid), "the worker {pid} is still there");
        let started = Instant::now();
        let error = worker
            .transcribe(
                &[0.1],
                None,
                &[],
                None,
                Style::Verbatim,
                Duration::from_secs(10),
            )
            .unwrap_err();
        assert_eq!(format!("{error:#}"), "the dictation worker has stopped");
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    /// A worker that doesn't read its input can't hold `transcribe` past
    /// its deadline, however much audio is waiting to be written.
    #[cfg(unix)]
    #[test]
    fn a_worker_that_never_reads_cannot_outlast_the_deadline() {
        let worker = WorkerProcess::start(
            script(&format!("printf '%s\\n' '{LOADED}'; exec sleep 30")),
            Duration::from_secs(10),
        )
        .unwrap();
        let pid = pid(&worker);
        let (result, _worker, took) =
            transcribe_within(worker, vec![0.1; 1_000_000], Duration::from_millis(300));
        assert_eq!(
            result,
            Err("the dictation worker did not transcribe in time".into())
        );
        assert!(took < Duration::from_secs(3), "{took:?}");
        assert!(!exists(pid), "the worker {pid} is still there");
    }

    /// Listing the devices starts a worker with no model that tells them
    /// and ends; one that fails says why.
    #[cfg(unix)]
    #[test]
    fn the_devices_are_listed_by_a_worker_with_no_model() {
        let devices = list_devices(
            script(
                r#"printf '%s\n' 'Vulkan: one device' '{"type":"devices","devices":[{"id":"8f1c","name":"Vulkan0","description":"RTX","kind":"vulkan","type":"gpu","memoryTotal":8}]}'"#,
            ),
            Path::new("/n"),
            Duration::from_secs(10),
            |_| {},
            || {},
            |_| {},
        )
        .unwrap();
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].id, "8f1c");
        assert_eq!(devices[0].device_type, DeviceType::Gpu);
        let error = list_devices(
            script(r#"printf '%s\n' '{"type":"error","id":null,"message":"no Vulkan"}'; exit 1"#),
            Path::new("/n"),
            Duration::from_secs(10),
            |_| {},
            || {},
            |_| {},
        )
        .unwrap_err();
        assert_eq!(format!("{error:#}"), "no Vulkan");
        let error = list_devices(
            script("exec sleep 30"),
            Path::new("/n"),
            Duration::from_millis(200),
            |_| {},
            || {},
            |_| {},
        )
        .unwrap_err();
        assert_eq!(
            format!("{error:#}"),
            "the dictation worker did not list the devices in time"
        );
    }

    #[test]
    fn the_list_devices_arguments_need_only_the_engine() {
        let strings = |args: &[&str]| args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>();
        assert_eq!(
            list_args(&strings(&["--native", "/n"])),
            Ok(PathBuf::from("/n"))
        );
        assert_eq!(
            list_args(&strings(&[])),
            Err("usage: gentle-shell-server dictation-worker --list-devices --native <dir>".into())
        );
        let line: Vec<String> = list_devices_args(Path::new("/n"))
            .into_iter()
            .map(|arg| arg.into_string().unwrap())
            .collect();
        assert_eq!(
            line,
            ["dictation-worker", "--list-devices", "--native", "/n"]
        );
    }

    /// A worker that ended mid-run is stopped, which the supervisor reads
    /// as a crash.
    #[cfg(unix)]
    #[test]
    fn a_worker_that_ended_is_stopped() {
        let mut worker = WorkerProcess::start(
            script(&format!(
                "printf '%s\\n' '{LOADED}'; IFS= read -r header; exit 3"
            )),
            Duration::from_secs(10),
        )
        .unwrap();
        assert!(!worker.stopped());
        let error = worker
            .transcribe(
                &[0.1],
                None,
                &[],
                None,
                Style::Verbatim,
                Duration::from_secs(10),
            )
            .unwrap_err();
        assert!(format!("{error:#}").contains("ended"), "{error:#}");
        assert!(worker.stopped());
    }

    /// T2t.3: what follows a stop runs once the worker is reaped, once,
    /// and for a worker stopped before too.
    #[cfg(unix)]
    #[test]
    fn what_follows_a_stop_runs_once_the_worker_is_reaped() {
        let mut worker = WorkerProcess::start(
            script(&format!("printf '%s\\n' '{LOADED}'; exec sleep 30")),
            Duration::from_secs(10),
        )
        .unwrap();
        let pid = pid(&worker);
        let (sender, receiver) = std::sync::mpsc::channel();
        let reaped = sender.clone();
        worker.stop_and(move || reaped.send(exists(pid)).unwrap());
        assert_eq!(receiver.recv_timeout(Duration::from_secs(10)), Ok(false));
        worker.stop_and(move || sender.send(true).unwrap());
        assert_eq!(receiver.recv_timeout(Duration::from_secs(10)), Ok(true));
        assert!(receiver.try_recv().is_err(), "told twice");
    }

    /// A tracer holding a process: until it is dropped (killed), that
    /// process, once killed, can't be reaped by its parent, like a worker
    /// stuck in a driver.
    #[cfg(target_os = "linux")]
    pub(crate) struct Frozen(std::process::Child);

    #[cfg(target_os = "linux")]
    impl Drop for Frozen {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// Freeze the reaping of process `pid`: a tracer attaches to it and
    /// stops itself. `None`, said on stderr, where there is no python3 or
    /// the attach is refused (Yama's `ptrace_scope` 1 refuses a tracer that
    /// isn't the process's ancestor, as on CI): the caller skips its test.
    #[cfg(target_os = "linux")]
    pub(crate) fn freeze_reaping(pid: u32) -> Option<Frozen> {
        let spawned = Command::new("python3")
            .args([
                "-I",
                "-c",
                r#"
import ctypes, os, signal, sys
libc = ctypes.CDLL(None, use_errno=True)
pid = int(sys.argv[1])
if libc.ptrace(16, pid, None, None) != 0:
    sys.exit("attach failed %d" % ctypes.get_errno())
os.waitpid(pid, 0x40000000)
print("attached", flush=True)
os.kill(os.getpid(), signal.SIGSTOP)
"#,
                &pid.to_string(),
            ])
            .stdout(Stdio::piped())
            .spawn();
        let mut tracer = match spawned {
            Ok(tracer) => Frozen(tracer),
            Err(error) => {
                eprintln!("skipped: no python3 to freeze a worker ({error})");
                return None;
            }
        };
        let mut line = String::new();
        let stdout = tracer.0.stdout.take().expect("piped");
        let _ = BufReader::new(stdout).read_line(&mut line);
        if line.trim() != "attached" {
            eprintln!("skipped: could not attach to process {pid} to freeze it");
            return None;
        }
        let stat = format!("/proc/{}/stat", tracer.0.id());
        let until = Instant::now() + Duration::from_secs(10);
        while !std::fs::read_to_string(&stat).is_ok_and(|stat| {
            stat.rsplit(')')
                .next()
                .is_some_and(|rest| rest.trim_start().starts_with('T'))
        }) {
            assert!(Instant::now() < until, "the tracer never stopped itself");
            std::thread::sleep(Duration::from_millis(5));
        }
        Some(tracer)
    }

    /// T2u.1: a worker stopped once (its kill not reaped in time, so left
    /// to the thread that waits for it) and stopped again, as
    /// `Counted::drop` does after a run timed out, tells what follows only
    /// once that thread sees it end; the second stop tells it is stuck.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_stop_after_an_inner_stop_waits_for_the_reaper() {
        let mut worker = WorkerProcess::start(
            script(&format!("printf '%s\\n' '{LOADED}'; exec sleep 60")),
            Duration::from_secs(10),
        )
        .unwrap();
        let pid = pid(&worker);
        let Some(tracer) = freeze_reaping(pid) else {
            return;
        };
        // As a timed-out run does inside `transcribe`.
        assert_eq!(worker.stop(), "still ending after it was killed");
        let (sender, reaped) = mpsc::channel();
        let first = sender.clone();
        worker.stop_and(move || first.send("stop_and").unwrap());
        let (told, stuck) = mpsc::channel();
        worker.stop_then(
            move || sender.send("stop_then").unwrap(),
            move |pid| told.send(pid).unwrap(),
        );
        assert_eq!(stuck.try_recv(), Ok(pid));
        assert_eq!(
            reaped.recv_timeout(Duration::from_millis(500)),
            Err(mpsc::RecvTimeoutError::Timeout),
            "told reaped while the worker is still unreaped"
        );
        assert!(exists(pid));
        drop(tracer);
        let mut told: Vec<_> = (0..2)
            .map(|_| reaped.recv_timeout(Duration::from_secs(10)).unwrap())
            .collect();
        told.sort();
        assert_eq!(told, ["stop_and", "stop_then"]);
        assert!(!exists(pid), "the worker {pid} is still there");
        // Reaped, a stop tells at once, and never that it is stuck.
        let (sender, reaped) = mpsc::channel();
        worker.stop_then(
            move || sender.send(()).unwrap(),
            |pid| panic!("told {pid} stuck once reaped"),
        );
        assert_eq!(reaped.try_recv(), Ok(()));
    }

    /// T2u.1: a listing worker that doesn't answer in time and isn't
    /// reaped after its kill tells that it is stuck, and that it is gone
    /// only once it is.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_listing_worker_stuck_after_its_timeout_is_told_gone_only_once_reaped() {
        let (killers, started) = mpsc::channel();
        let (sender, reaped) = mpsc::channel();
        let (told, stuck) = mpsc::channel();
        let listing = std::thread::spawn(move || {
            list_devices(
                script("exec sleep 60"),
                Path::new("/n"),
                Duration::from_secs(2),
                move |killer| killers.send(killer).unwrap(),
                move || sender.send(()).unwrap(),
                move |pid| told.send(pid).unwrap(),
            )
            .map_err(|error| format!("{error:#}"))
        });
        let killer: Killer = started.recv_timeout(Duration::from_secs(10)).unwrap();
        let pid = killer
            .0
            .lock()
            .unwrap()
            .as_ref()
            .expect("the listing worker runs")
            .id();
        let tracer = freeze_reaping(pid);
        let listed = listing.join().unwrap();
        assert_eq!(
            listed,
            Err("the dictation worker did not list the devices in time".into())
        );
        let Some(tracer) = tracer else {
            return;
        };
        assert_eq!(stuck.try_recv(), Ok(pid));
        assert_eq!(
            reaped.recv_timeout(Duration::from_millis(500)),
            Err(mpsc::RecvTimeoutError::Timeout),
            "told gone while the listing worker is still unreaped"
        );
        drop(tracer);
        assert_eq!(reaped.recv_timeout(Duration::from_secs(10)), Ok(()));
        assert!(!exists(pid), "the worker {pid} is still there");
    }

    /// T2u.6: finding a worker ended never waits: the look that finds it
    /// ended reaps it, and what follows its stop is told at once.
    #[cfg(unix)]
    #[test]
    fn a_worker_found_ended_is_reaped_without_waiting() {
        let mut worker = WorkerProcess::start(
            script(&format!("printf '%s\\n' '{LOADED}'; exit 3")),
            Duration::from_secs(10),
        )
        .unwrap();
        let pid = pid(&worker);
        let until = Instant::now() + Duration::from_secs(5);
        let how = loop {
            let looked = Instant::now();
            let ended = worker.ended();
            assert!(looked.elapsed() < Duration::from_millis(200), "it waited");
            if let Some(how) = ended {
                break how;
            }
            assert!(Instant::now() < until, "never found ended");
            std::thread::sleep(Duration::from_millis(5));
        };
        assert!(how.contains('3'), "{how}");
        assert!(worker.stopped());
        assert!(!exists(pid), "the worker {pid} is still there");
        let (sender, reaped) = mpsc::channel();
        worker.stop_then(
            move || sender.send(()).unwrap(),
            |pid| panic!("told {pid} stuck once reaped"),
        );
        assert_eq!(reaped.try_recv(), Ok(()));
    }

    #[cfg(unix)]
    #[test]
    fn dropping_the_client_kills_and_reaps_the_worker() {
        let worker = WorkerProcess::start(
            script(&format!("printf '%s\\n' '{LOADED}'; exec sleep 30")),
            Duration::from_secs(10),
        )
        .unwrap();
        let pid = pid(&worker);
        assert!(exists(pid));
        drop(worker);
        assert!(!exists(pid), "the worker {pid} is still there");
    }

    /// A worker killed from another thread while it loads its model ends
    /// the wait for it at once, and is reaped; killing it again once it is
    /// gone does nothing.
    #[cfg(unix)]
    #[test]
    fn a_killer_ends_a_worker_that_is_still_loading() {
        let mut worker = WorkerProcess::launch(script("exec sleep 30")).unwrap();
        let pid = pid(&worker);
        let killer = worker.killer();
        let started = Instant::now();
        let waiting = std::thread::spawn(move || {
            let loaded = worker
                .wait_loaded(Duration::from_secs(20))
                .map_err(|error| format!("{error:#}"));
            (loaded, worker)
        });
        killer.kill();
        let (loaded, worker) = waiting.join().unwrap();
        let error = loaded.unwrap_err();
        assert!(error.starts_with("the dictation worker ended"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(worker.stopped());
        assert!(!exists(pid), "the worker {pid} is still there");
        killer.kill();
    }

    /// A worker that died while idle is found ended, saying how, before
    /// anyone hands it audio; one alive is not.
    #[cfg(unix)]
    #[test]
    fn a_worker_that_died_while_idle_is_found_ended() {
        let mut worker = WorkerProcess::start(
            script(&format!("printf '%s\\n' '{LOADED}'; exec sleep 30")),
            Duration::from_secs(10),
        )
        .unwrap();
        assert_eq!(worker.ended(), None);
        let pid = pid(&worker);
        assert!(
            Command::new("sh")
                .arg("-c")
                .arg(format!("kill -9 {pid}"))
                .status()
                .unwrap()
                .success()
        );
        let until = Instant::now() + Duration::from_secs(5);
        let how = loop {
            if let Some(how) = worker.ended() {
                break how;
            }
            assert!(Instant::now() < until, "never found ended");
            std::thread::sleep(Duration::from_millis(5));
        };
        assert!(how.contains('9'), "{how}");
        assert!(worker.stopped());
        assert!(!exists(pid), "the worker {pid} is still there");
    }

    /// A run the GPU's backend failed is told apart from any other failed
    /// run, and neither stops the worker.
    #[cfg(unix)]
    #[test]
    fn a_run_the_gpu_backend_failed_says_so() {
        let mut worker = WorkerProcess::start(
            script(&format!(
                r#"printf '%s\n' '{LOADED}'
IFS= read -r header
head -c 4 >/dev/null
printf '%s\n' '{{"type":"error","id":1,"message":"vulkan: device lost","backend":true}}'
IFS= read -r header
head -c 4 >/dev/null
printf '%s\n' '{{"type":"error","id":2,"message":"the model refused it"}}'
exec cat >/dev/null"#
            )),
            Duration::from_secs(10),
        )
        .unwrap();
        let error = worker
            .transcribe(
                &[0.1],
                None,
                &[],
                None,
                Style::Verbatim,
                Duration::from_secs(10),
            )
            .unwrap_err();
        assert_eq!(
            error
                .downcast_ref::<BackendFailure>()
                .map(|failed| failed.0.as_str()),
            Some("vulkan: device lost")
        );
        assert_eq!(format!("{error:#}"), "vulkan: device lost");
        let error = worker
            .transcribe(
                &[0.1],
                None,
                &[],
                None,
                Style::Verbatim,
                Duration::from_secs(10),
            )
            .unwrap_err();
        assert!(error.downcast_ref::<BackendFailure>().is_none());
        assert_eq!(format!("{error:#}"), "the model refused it");
        assert!(!worker.stopped());
    }

    /// Lines on the worker's stdout that aren't replies (not UTF-8, cut
    /// short, a driver talking) are skipped, never taken as its end.
    #[cfg(unix)]
    #[test]
    fn junk_on_the_workers_stdout_is_skipped() {
        let mut worker = WorkerProcess::start(
            script(&format!(
                r#"printf '\377\376 not text\n'
printf '{{"type":"loaded"\n'
printf '%s\n' '{LOADED}'
IFS= read -r header
head -c 8 >/dev/null
printf '\200\n{{"type":"text","id":1,\n\n'
printf '%s\n' '{{"type":"text","id":1,"text":"hola","ms":3}}'
exec cat >/dev/null"#
            )),
            Duration::from_secs(10),
        )
        .unwrap();
        assert_eq!(worker.loaded().device, "Test CPU");
        assert_eq!(
            worker
                .transcribe(
                    &[0.1, 0.2],
                    None,
                    &[],
                    None,
                    Style::Verbatim,
                    Duration::from_secs(10)
                )
                .unwrap()
                .text,
            "hola"
        );
    }

    /// A request the worker refused is not the worker failing: the run in
    /// flight still gets its text.
    #[cfg(unix)]
    #[test]
    fn a_rejected_reply_does_not_fail_the_run_in_flight() {
        let mut worker = WorkerProcess::start(
            script(&format!(
                r#"printf '%s\n' '{LOADED}'
IFS= read -r header
head -c 8 >/dev/null
printf '%s\n' '{{"type":"rejected","id":null,"message":"a request must be a JSON object"}}' '{{"type":"text","id":1,"text":"hola","ms":3}}'
exec cat >/dev/null"#
            )),
            Duration::from_secs(10),
        )
        .unwrap();
        assert_eq!(
            worker
                .transcribe(
                    &[0.1, 0.2],
                    None,
                    &[],
                    None,
                    Style::Verbatim,
                    Duration::from_secs(10)
                )
                .unwrap()
                .text,
            "hola"
        );
    }

    fn codes(codes: &[&str]) -> Vec<String> {
        codes.iter().map(|code| code.to_string()).collect()
    }

    /// What a run gave: `text` in `language`, nothing said of
    /// identification.
    fn said(text: &str, language: Option<&str>) -> Said {
        Said {
            text: text.into(),
            language: language.map(String::from),
            langid: None,
        }
    }

    /// A run carries its preferred codes, left out of the header when it
    /// has none (as a header from before them reads).
    #[test]
    fn a_run_carries_its_preferred_languages_when_it_has_some() {
        let bytes = encode_run(
            5,
            None,
            &codes(&["es", "en-US"]),
            None,
            Style::Verbatim,
            &[0.5],
        );
        let newline = bytes.iter().position(|&b| b == b'\n').unwrap();
        let header = std::str::from_utf8(&bytes[..=newline]).unwrap();
        assert_eq!(
            json_line(header),
            json!({"type": "run", "id": 5, "samples": 1, "language": null,
                "preferred": ["es", "en-US"]})
        );
        assert_eq!(
            read_request(&mut io::Cursor::new(bytes)).unwrap(),
            Next::Run {
                id: 5,
                language: None,
                style: Style::Verbatim,
                preferred: codes(&["es", "en-US"]),
                pcm: vec![0.5],
                langid: None,
            }
        );
        let none = encode_run(6, None, &[], None, Style::Verbatim, &[0.5]);
        assert!(!String::from_utf8_lossy(&none).contains("preferred"));
        for line in [
            r#"{"type":"run","id":1,"samples":2}"#,
            r#"{"type":"run","id":1,"samples":2,"preferred":null}"#,
        ] {
            assert_eq!(
                decode_request(line),
                Ok(Request::Run {
                    id: 1,
                    samples: 2,
                    language: None,
                    style: Style::Verbatim,
                    preferred: Vec::new(),
                    langid: None,
                }),
                "{line}"
            );
        }
        for line in [
            r#"{"type":"run","id":1,"samples":2,"preferred":"es"}"#,
            r#"{"type":"run","id":1,"samples":2,"preferred":["es",3]}"#,
        ] {
            assert_eq!(
                decode_request(line),
                Err("preferred must be a list of language codes".to_string()),
                "{line}"
            );
        }
    }

    /// A text reply says its language when known, and a loaded one the
    /// codes a hint may name; either is left out when there is none, and a
    /// reply from before them reads as none.
    #[test]
    fn replies_say_the_language_and_the_codes_a_hint_may_name() {
        let said = Reply::Text {
            id: 2,
            text: "hello".into(),
            ms: 9,
            language: Some("en".into()),
            langid: None,
        };
        let line = encode_reply(&said);
        assert_eq!(
            json_line(&line),
            json!({"type": "text", "id": 2, "text": "hello", "ms": 9, "language": "en"})
        );
        assert_eq!(decode_reply(&line), Ok(said));
        let loaded = Reply::Loaded {
            backend: "CPU".into(),
            device: "Ryzen".into(),
            ms: 30,
            warmup_ms: 10,
            fallback: None,
            languages: codes(&["en", "es"]),
            langid: None,
        };
        let line = encode_reply(&loaded);
        assert_eq!(
            json_line(&line),
            json!({"type": "loaded", "backend": "CPU", "device": "Ryzen", "ms": 30,
                "warmupMs": 10, "languages": ["en", "es"]})
        );
        assert_eq!(decode_reply(&line), Ok(loaded));
        assert_eq!(
            decode_reply(r#"{"type":"text","id":2,"text":"x","ms":1,"language":""}"#),
            Ok(Reply::Text {
                id: 2,
                text: "x".into(),
                ms: 1,
                language: None,
                langid: None,
            })
        );
        assert_eq!(
            decode_reply(
                r#"{"type":"loaded","backend":"b","device":"d","ms":1,"warmupMs":1,"languages":"en"}"#
            ),
            Err("a loaded reply's languages must be a list of codes".to_string())
        );
    }

    /// Each run is handed its preferred codes, and its reply says the
    /// language the run gave.
    #[test]
    fn the_worker_hands_each_run_its_preferred_codes_and_says_its_language() {
        let mut stream = encode_run(
            1,
            None,
            &codes(&["es", "en"]),
            None,
            Style::Verbatim,
            &[0.5],
        );
        stream.extend_from_slice(&encode_run(
            2,
            Some("fr"),
            &[],
            None,
            Style::Verbatim,
            &[0.5],
        ));
        let mut output = Vec::new();
        let mut heard = Vec::new();
        answer(&mut io::Cursor::new(stream), &mut output, &[], |asked| {
            let (language, preferred) = (asked.language, asked.preferred);
            heard.push((language.map(String::from), preferred.to_vec()));
            let chosen = language.map_or_else(|| preferred[1].clone(), String::from);
            Ok(said("hello", Some(&chosen)))
        })
        .unwrap();
        assert_eq!(
            heard,
            vec![
                (None, codes(&["es", "en"])),
                (Some("fr".into()), Vec::new())
            ]
        );
        let lines: Vec<Value> = String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(lines[0]["language"], "en");
        assert_eq!(lines[1]["language"], "fr");
    }

    /// What identification chooses among: preferred codes the model takes
    /// (listed, or by their primary subtag), with a label of the
    /// identification model (by the code, else its primary subtag), in
    /// order, one per label.
    #[test]
    fn identification_chooses_among_the_preferred_codes_the_model_takes() {
        let labels = |code: &str| match code {
            "en" => Some(20),
            "es" => Some(21),
            "he" | "iw" => Some(40),
            "pt" => Some(60),
            _ => None,
        };
        let choice = |code: &str, asked: &str, index| Choice {
            code: code.into(),
            asked: asked.into(),
            index,
        };
        let whisper = codes(&["en", "es", "he", "pt", "yue"]);
        assert_eq!(
            langid_choices(
                &codes(&["es", "en-US", "yue", "fr", "en", "iw", "pt-BR"]),
                &whisper,
                labels
            ),
            vec![
                choice("es", "es", 21),
                choice("en-US", "en", 20),
                choice("pt-BR", "pt", 60),
            ]
        );
        // `iw` isn't a code the model takes (it lists `he`); `he` is.
        assert_eq!(
            langid_choices(&codes(&["he"]), &whisper, labels),
            vec![choice("he", "he", 40)]
        );
        // A model that advertises no codes takes no hint: nothing to choose.
        assert!(langid_choices(&codes(&["es", "en"]), &[], labels).is_empty());
        assert!(langid_choices(&[], &whisper, labels).is_empty());
    }

    /// The most likely preferred code is told to the model, unless the
    /// preferred codes together hold less than [`MIN_PREFERRED_MASS`] of
    /// the probability (the speech is in another language) or nothing was
    /// ranked.
    #[test]
    fn the_most_likely_preferred_code_is_chosen_unless_the_speech_is_in_none() {
        let choices = vec![
            Choice {
                code: "es".into(),
                asked: "es".into(),
                index: 21,
            },
            Choice {
                code: "en-US".into(),
                asked: "en".into(),
                index: 20,
            },
        ];
        let found = |allowed_mass, ranked: &[i32]| ffi::Identified {
            allowed_mass,
            ranked: ranked.to_vec(),
        };
        assert_eq!(
            choose_preferred(&choices, &found(0.30, &[20, 21])),
            Some("en-US".to_string())
        );
        assert_eq!(
            choose_preferred(&choices, &found(MIN_PREFERRED_MASS, &[21, 20])),
            Some("es".to_string())
        );
        assert_eq!(choose_preferred(&choices, &found(0.0045, &[21, 20])), None);
        assert_eq!(choose_preferred(&choices, &found(f32::NAN, &[21])), None);
        assert_eq!(choose_preferred(&choices, &found(1.0, &[])), None);
        assert_eq!(choose_preferred(&choices, &found(1.0, &[99])), None);
        assert_eq!(MIN_PREFERRED_MASS, 0.05);
    }

    #[test]
    fn the_identification_model_is_passed_to_the_worker() {
        let args = WorkerArgs {
            native: "/n".into(),
            model: "/m.gguf".into(),
            device: Device::Auto,
            threads: 0,
            langid: Some("/state/dictation/models/lang-id.gguf".into()),
        };
        let line: Vec<String> = args
            .to_args()
            .into_iter()
            .map(|arg| arg.into_string().unwrap())
            .collect();
        assert_eq!(
            line[line.len() - 2..],
            ["--langid", "/state/dictation/models/lang-id.gguf"]
        );
        assert_eq!(WorkerArgs::parse(&line[1..]), Ok(args));
        // Without one, nothing is passed.
        let plain = WorkerArgs {
            langid: None,
            ..WorkerArgs::parse(&line[1..]).unwrap()
        };
        assert!(!plain.to_args().iter().any(|arg| arg == "--langid"));
    }

    /// T9s.2/T9s.5: a run with preferred codes may carry the language
    /// identification model, for a worker started without it; left out of
    /// the header when it has none.
    #[test]
    fn a_run_carries_the_identification_model_when_it_has_one() {
        let file = Path::new("/state/dictation/models/lang-id.gguf");
        let bytes = encode_run(
            7,
            None,
            &codes(&["es"]),
            Some(file),
            Style::Verbatim,
            &[0.5],
        );
        let newline = bytes.iter().position(|&b| b == b'\n').unwrap();
        let header = std::str::from_utf8(&bytes[..=newline]).unwrap();
        assert_eq!(
            json_line(header),
            json!({"type": "run", "id": 7, "samples": 1, "language": null,
                "preferred": ["es"], "langid": "/state/dictation/models/lang-id.gguf"})
        );
        assert_eq!(
            read_request(&mut io::Cursor::new(bytes)).unwrap(),
            Next::Run {
                id: 7,
                language: None,
                style: Style::Verbatim,
                preferred: codes(&["es"]),
                langid: Some(file.to_path_buf()),
                pcm: vec![0.5],
            }
        );
        let none = encode_run(8, None, &[], None, Style::Verbatim, &[0.5]);
        assert!(!String::from_utf8_lossy(&none).contains("langid"));
        for line in [
            r#"{"type":"run","id":1,"samples":2,"langid":3}"#,
            r#"{"type":"run","id":1,"samples":2,"langid":""}"#,
        ] {
            assert_eq!(
                decode_request(line),
                Err("langid must be a file's path".to_string()),
                "{line}"
            );
        }
    }

    /// T9s.4/T9s.6: `loaded` and `text` say how loading language
    /// identification went (its own time, apart from the model's `ms`, or
    /// why it can't be used); a reply from before them, or one where it
    /// wasn't tried, says nothing.
    #[test]
    fn replies_say_how_loading_language_identification_went() {
        let loaded = |langid| Reply::Loaded {
            backend: "CPU".into(),
            device: "Ryzen".into(),
            ms: 30,
            warmup_ms: 10,
            fallback: None,
            languages: codes(&["en"]),
            langid,
        };
        let ready = loaded(Some(LangidNews::Ready(120)));
        let line = encode_reply(&ready);
        assert_eq!(json_line(&line)["langidMs"], 120);
        assert_eq!(json_line(&line)["ms"], 30);
        assert_eq!(decode_reply(&line), Ok(ready));
        let failed = loaded(Some(LangidNews::Failed(
            "no language identification".into(),
        )));
        let line = encode_reply(&failed);
        assert_eq!(
            json_line(&line)["langidError"],
            "no language identification"
        );
        assert_eq!(decode_reply(&line), Ok(failed));
        let untried = encode_reply(&loaded(None));
        assert!(!untried.contains("langid"), "{untried}");
        let text = Reply::Text {
            id: 3,
            text: "hello".into(),
            ms: 400,
            language: Some("en".into()),
            langid: Some(LangidNews::Failed("corrupt".into())),
        };
        let line = encode_reply(&text);
        assert_eq!(json_line(&line)["langidError"], "corrupt");
        assert_eq!(decode_reply(&line), Ok(text));
        // An error wins over a time; an empty one is none.
        assert_eq!(
            LangidNews::read(&json!({"langidMs": 5, "langidError": "broken"})),
            Some(LangidNews::Failed("broken".into()))
        );
        assert_eq!(LangidNews::read(&json!({"langidError": ""})), None);
    }

    /// T9s.9: requests and replies with fields this build doesn't know
    /// still read (the server and its worker are one program, but a
    /// worker may outlive an update of the file).
    #[test]
    fn worker_lines_with_unknown_fields_still_read() {
        assert_eq!(
            decode_request(r#"{"type":"run","id":1,"samples":2,"later":{"x":1}}"#),
            Ok(Request::Run {
                id: 1,
                samples: 2,
                language: None,
                style: Style::Verbatim,
                preferred: Vec::new(),
                langid: None,
            })
        );
        assert_eq!(
            decode_reply(r#"{"type":"text","id":2,"text":"x","ms":1,"later":true}"#),
            Ok(Reply::Text {
                id: 2,
                text: "x".into(),
                ms: 1,
                language: None,
                langid: None,
            })
        );
        assert!(matches!(
            decode_reply(
                r#"{"type":"loaded","backend":"b","device":"d","ms":1,"warmupMs":1,"vram":9}"#
            ),
            Ok(Reply::Loaded { langid: None, .. })
        ));
    }

    /// T9s.7 (R3-002): the glue that decides a run's language hint. A
    /// language asked for wins and nothing is identified; with no
    /// preferred codes, or a model that advertises no codes, nothing is
    /// identified and the model detects; otherwise identification's choice
    /// is the hint, else the model detects. The language said is the hint,
    /// else the one detected; a failed run is the answer.
    #[test]
    fn a_runs_language_is_the_one_asked_else_identified_else_detected() {
        let whisper = codes(&["en", "es"]);
        let preferred = codes(&["es", "en"]);
        let decide = |language: Option<&str>,
                      preferred: &[String],
                      languages: &[String],
                      identified: Option<&str>| {
            let mut asked_identify = false;
            let mut told = None;
            let ran = run_in_language(
                language,
                preferred,
                languages,
                || {
                    asked_identify = true;
                    identified.map(String::from)
                },
                |hint| {
                    told = Some(hint.map(String::from));
                    Ok(("text".into(), Some("de".into())))
                },
            )
            .unwrap();
            (asked_identify, told.unwrap(), ran.1)
        };
        let some = |code: &str| Some(code.to_string());
        // Asked: used alone, nothing identified.
        assert_eq!(
            decide(Some("fr"), &preferred, &whisper, Some("en")),
            (false, some("fr"), some("fr"))
        );
        // Nothing preferred, or a model that takes no hint: detected.
        assert_eq!(
            decide(None, &[], &whisper, Some("en")),
            (false, None, some("de"))
        );
        assert_eq!(
            decide(None, &preferred, &[], Some("en")),
            (false, None, some("de"))
        );
        // Identified: told and said.
        assert_eq!(
            decide(None, &preferred, &whisper, Some("en")),
            (true, some("en"), some("en"))
        );
        // Nothing identified (none of them, too short, it failed): detected.
        assert_eq!(
            decide(None, &preferred, &whisper, None),
            (true, None, some("de"))
        );
        // A failed run is the answer, its backend kept.
        let failed = run_in_language(
            None,
            &[],
            &whisper,
            || None,
            |_| {
                Err(ffi::Failure {
                    backend: true,
                    error: anyhow!("device lost"),
                })
            },
        )
        .unwrap_err();
        assert!(failed.backend);
    }

    /// T9s.4/T9s.5: the identification model is loaded once its file is
    /// known (at start, or from a run) and there; how it went is said once;
    /// one that failed isn't tried again by this worker.
    #[test]
    fn the_identification_model_loads_once_its_file_is_known_and_there() {
        let dir = std::env::temp_dir().join(format!("gss-worker-langid-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("lang-id.gguf");
        let mut loads = 0;
        let mut identifier: Identifier<&str> = Identifier::Waiting(None);
        // Started without it, and a run without it: nothing to load.
        let (langid, news) = identifier.get(None, |_| {
            loads += 1;
            Ok("ready")
        });
        assert_eq!((langid.is_none(), news), (true, None));
        // A run brings it, not downloaded yet: still waiting.
        let (langid, news) = identifier.get(Some(&file), |_| {
            loads += 1;
            Ok("ready")
        });
        assert_eq!((langid.is_none(), news), (true, None));
        // Downloaded: the next run loads it, once.
        std::fs::write(&file, b"gguf").unwrap();
        let (langid, news) = identifier.get(None, |path| {
            assert_eq!(path, file);
            loads += 1;
            Ok("ready")
        });
        assert_eq!(langid.as_deref(), Some(&"ready"));
        assert!(matches!(news, Some(LangidNews::Ready(_))), "{news:?}");
        let (langid, news) = identifier.get(Some(&file), |_| {
            loads += 1;
            Ok("again")
        });
        assert_eq!((langid.as_deref(), news), (Some(&"ready"), None));
        assert_eq!(loads, 1);
        // One that fails says why once, and isn't tried again.
        let mut broken: Identifier<&str> = Identifier::Waiting(Some(file.clone()));
        let (langid, news) =
            broken.get(None, |_| Err("not a language identification model".into()));
        assert_eq!(
            (langid.is_none(), news),
            (
                true,
                Some(LangidNews::Failed(
                    "not a language identification model".into()
                ))
            )
        );
        let (langid, news) = broken.get(Some(&file), |_| -> Result<&str, String> {
            panic!("tried again")
        });
        assert_eq!((langid.is_none(), news), (true, None));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The client sends a run's preferred codes and reads the language it
    /// was given back.
    #[cfg(unix)]
    #[test]
    fn the_client_sends_the_preferred_codes_and_reads_the_language() {
        let mut worker = WorkerProcess::start(
            script(
                r#"printf '%s\n' '{"type":"loaded","backend":"cpu","device":"Test CPU","ms":5,"warmupMs":2,"languages":["en","es"]}'
IFS= read -r header
head -c 4 >/dev/null
case "$header" in *'"preferred":["es","en"]'*) said=en ;; *) said=none ;; esac
printf '{"type":"text","id":1,"text":"hello","ms":3,"language":"%s"}\n' "$said""#,
            ),
            Duration::from_secs(10),
        )
        .unwrap();
        assert_eq!(worker.loaded().languages, codes(&["en", "es"]));
        assert_eq!(
            worker
                .transcribe(
                    &[0.1],
                    None,
                    &codes(&["es", "en"]),
                    None,
                    Style::Verbatim,
                    Duration::from_secs(10)
                )
                .unwrap(),
            Transcript {
                text: "hello".into(),
                ms: 3,
                language: Some("en".into()),
                langid: None,
            }
        );
    }

    /// Language identification with the real engine: an English clip,
    /// detecting with Spanish and English preferred, is told English, which
    /// identification chose; with Spanish and French preferred the speech is
    /// in neither, so the model detects it (English) itself. Needs
    /// `GSS_TRANSCRIBE_NATIVE`, `GSS_TRANSCRIBE_MODEL` (a multilingual
    /// model), `GSS_TRANSCRIBE_LANGID` (lang-id-voxlingua107-ecapa-Q8_0.gguf)
    /// and `GSS_TRANSCRIBE_AUDIO` (16 kHz mono 16-bit English speech).
    #[test]
    #[ignore = "needs GSS_TRANSCRIBE_NATIVE, _MODEL, _LANGID and _AUDIO"]
    fn the_real_engine_prefers_among_the_preferred_languages() {
        let vars = ["NATIVE", "MODEL", "LANGID", "AUDIO"]
            .map(|name| std::env::var_os(format!("GSS_TRANSCRIBE_{name}")));
        let [Some(native), Some(model), Some(langid), Some(audio)] = vars else {
            eprintln!("skipped: GSS_TRANSCRIBE_NATIVE, _MODEL, _LANGID and _AUDIO are not all set");
            return;
        };
        let pcm = wav(Path::new(&audio));
        let device = std::env::var("GSS_TRANSCRIBE_DEVICE")
            .map(|device| parse_device(&device).unwrap())
            .unwrap_or_default();
        // Identification alone: it chooses English among Spanish and
        // English, and nothing among Spanish and French.
        let engine = ffi::Engine::open(Path::new(&native)).unwrap();
        let mut identifier = engine
            .load_langid(Path::new(&langid), None, 0)
            .map_err(|failed| failed.error)
            .unwrap();
        assert_eq!(identifier.min_audio_ms, 500);
        let whisper = codes(&["en", "es", "fr"]);
        assert_eq!(
            pick_preferred(&mut identifier, &pcm, &codes(&["es", "en"]), &whisper),
            Some("en".to_string())
        );
        assert_eq!(
            pick_preferred(&mut identifier, &pcm, &codes(&["es", "fr"]), &whisper),
            None
        );
        // A region form is identified by its language, and told as it is.
        assert_eq!(
            pick_preferred(&mut identifier, &pcm, &codes(&["es-MX", "en-US"]), &whisper),
            Some("en-US".to_string())
        );
        // Too short to identify: left to the model.
        assert_eq!(
            pick_preferred(
                &mut identifier,
                &pcm[..4_000],
                &codes(&["es", "en"]),
                &whisper
            ),
            None
        );
        // Long takes (verify mxez4u1j): the clip repeated to a minute, and
        // to almost the five minutes a take may last.
        for seconds in [60, 296] {
            let long: Vec<f32> = pcm.iter().copied().cycle().take(seconds * 16_000).collect();
            assert_eq!(
                pick_preferred(&mut identifier, &long, &codes(&["es", "en"]), &whisper),
                Some("en".to_string()),
                "{seconds} s"
            );
        }
        drop(identifier);
        // Through the worker loop.
        let args = WorkerArgs {
            native: native.into(),
            model: model.into(),
            device,
            threads: 0,
            langid: Some(PathBuf::from(&langid)),
        };
        let mut input = encode_run(1, None, &codes(&["es", "en"]), None, Style::Verbatim, &pcm);
        input.extend_from_slice(&encode_run(
            2,
            None,
            &codes(&["es", "fr"]),
            None,
            Style::Verbatim,
            &pcm,
        ));
        input.extend_from_slice(&encode_run(3, Some("en"), &[], None, Style::Verbatim, &pcm));
        let replies = served(&args, input);
        let [
            Reply::Devices(_),
            Reply::Loaded {
                languages,
                langid: Some(LangidNews::Ready(_)),
                ..
            },
            Reply::Text {
                id: 1,
                text,
                language: chosen,
                ..
            },
            Reply::Text {
                id: 2,
                language: detected,
                ..
            },
            Reply::Text {
                id: 3,
                language: told,
                ..
            },
        ] = replies.as_slice()
        else {
            panic!("unexpected replies: {replies:?}");
        };
        assert!(languages.iter().any(|code| code == "en"), "{languages:?}");
        assert!(!text.is_empty());
        assert_eq!(chosen.as_deref(), Some("en"), "chosen among es, en");
        assert_eq!(detected.as_deref(), Some("en"), "detected by the model");
        assert_eq!(told.as_deref(), Some("en"), "told");

        // T9s.2/T9s.5: started with nothing preferred, it doesn't load the
        // identification model; a run that brings it loads it, once.
        let langid_file = PathBuf::from(&langid);
        let plain = WorkerArgs {
            langid: None,
            ..args.clone()
        };
        let mut input = encode_run(1, None, &[], None, Style::Verbatim, &pcm);
        for id in [2, 3] {
            input.extend_from_slice(&encode_run(
                id,
                None,
                &codes(&["es", "en"]),
                Some(&langid_file),
                Style::Verbatim,
                &pcm,
            ));
        }
        let replies = served(&plain, input);
        let [
            Reply::Devices(_),
            Reply::Loaded { langid: None, .. },
            Reply::Text {
                id: 1,
                langid: None,
                ..
            },
            Reply::Text {
                id: 2,
                language: chosen,
                langid: Some(LangidNews::Ready(_)),
                ..
            },
            Reply::Text {
                id: 3,
                language: again,
                langid: None,
                ..
            },
        ] = replies.as_slice()
        else {
            panic!("unexpected replies: {replies:?}");
        };
        assert_eq!(chosen.as_deref(), Some("en"));
        assert_eq!(again.as_deref(), Some("en"));

        // T9s.4: an identification model that can't be loaded is said in
        // `loaded`, once; the runs go on, the model detecting.
        let dir = std::env::temp_dir().join(format!("gss-langid-corrupt-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let corrupt = dir.join("lang-id.gguf");
        std::fs::write(&corrupt, vec![7u8; 4096]).unwrap();
        let broken = WorkerArgs {
            langid: Some(corrupt.clone()),
            ..args.clone()
        };
        let input = encode_run(
            1,
            None,
            &codes(&["es", "en"]),
            Some(&corrupt),
            Style::Verbatim,
            &pcm,
        );
        let replies = served(&broken, input);
        std::fs::remove_dir_all(&dir).unwrap();
        let [
            Reply::Devices(_),
            Reply::Loaded {
                langid: Some(LangidNews::Failed(why)),
                ..
            },
            Reply::Text {
                id: 1,
                language: detected,
                langid: None,
                ..
            },
        ] = replies.as_slice()
        else {
            panic!("unexpected replies: {replies:?}");
        };
        assert!(why.contains("could not load the model"), "{why}");
        assert_eq!(detected.as_deref(), Some("en"));
    }

    /// The replies of a worker loop with `args` answering `input`.
    fn served(args: &WorkerArgs, input: Vec<u8>) -> Vec<Reply> {
        let mut output = Vec::new();
        serve(args, &mut io::Cursor::new(input), &mut output).unwrap();
        let replies: Vec<Reply> = String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|line| decode_reply(line).unwrap())
            .collect();
        for reply in &replies {
            eprintln!("{reply:?}");
        }
        replies
    }

    /// 16 kHz mono 16-bit PCM from a WAV file.
    fn wav(path: &Path) -> Vec<f32> {
        let bytes = std::fs::read(path).unwrap();
        let word = |at: usize| u16::from_le_bytes([bytes[at], bytes[at + 1]]);
        let long = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        assert_eq!(&bytes[..4], b"RIFF");
        assert_eq!(
            (word(22), long(24), word(34)),
            (1, 16_000, 16),
            "16 kHz mono 16-bit"
        );
        let mut at = 12;
        while &bytes[at..at + 4] != b"data" {
            at += 8 + long(at + 4) as usize;
        }
        let size = long(at + 4) as usize;
        bytes[at + 8..at + 8 + size]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&sample| f32::from(i16::from_le_bytes(sample)) / 32_768.0)
            .collect()
    }

    /// The real engine, end to end through the worker loop. Needs an
    /// extracted transcribe.cpp 0.6.0 bundle (`GSS_TRANSCRIBE_NATIVE`) and a
    /// GGUF model (`GSS_TRANSCRIBE_MODEL`); `GSS_TRANSCRIBE_AUDIO` may name a
    /// 16 kHz mono 16-bit WAV (else one second of silence) and
    /// `GSS_TRANSCRIBE_DEVICE` a device setting as JSON (else automatic).
    #[test]
    #[ignore = "needs GSS_TRANSCRIBE_NATIVE and GSS_TRANSCRIBE_MODEL"]
    fn the_real_engine_transcribes() {
        let (Some(native), Some(model)) = (
            std::env::var_os("GSS_TRANSCRIBE_NATIVE"),
            std::env::var_os("GSS_TRANSCRIBE_MODEL"),
        ) else {
            eprintln!("skipped: GSS_TRANSCRIBE_NATIVE and GSS_TRANSCRIBE_MODEL are not set");
            return;
        };
        let pcm = match std::env::var_os("GSS_TRANSCRIBE_AUDIO") {
            Some(audio) => wav(Path::new(&audio)),
            None => vec![0.0; 16_000],
        };
        let device = std::env::var("GSS_TRANSCRIBE_DEVICE")
            .map(|device| parse_device(&device).unwrap())
            .unwrap_or_default();
        let args = WorkerArgs {
            native: native.into(),
            model: model.into(),
            device,
            threads: 0,
            langid: None,
        };
        let mut input = encode_run(1, None, &[], None, Style::Verbatim, &pcm);
        input.extend_from_slice(encode_request(&Request::Devices).as_bytes());
        let mut output = Vec::new();
        serve(&args, &mut io::Cursor::new(input), &mut output).unwrap();
        let replies: Vec<Reply> = String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|line| decode_reply(line).unwrap())
            .collect();
        for reply in &replies {
            eprintln!("{reply:?}");
        }
        let [
            Reply::Devices(devices),
            Reply::Loaded { ms, warmup_ms, .. },
            Reply::Text { id: 1, ms: run, .. },
            Reply::Devices(again),
        ] = replies.as_slice()
        else {
            panic!("unexpected replies: {replies:?}");
        };
        eprintln!("load {ms} ms (warm-up {warmup_ms} ms), run {run} ms");
        assert!(!devices.is_empty());
        assert_eq!(devices, again);
    }
}
