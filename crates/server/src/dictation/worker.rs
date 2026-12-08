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
//! server → worker  {"type":"run","id":1,"samples":N,"language":"es"|null}
//!                  then N little-endian f32 (16 kHz mono, -1.0 to 1.0)
//!                  {"type":"devices"}
//! worker → server  {"type":"devices","devices":[{"id","name","description",
//!                    "kind","type","memoryTotal"}]}     first, then on request
//!                  {"type":"loaded","backend":"Vulkan1","device":"…","ms":812}
//!                  {"type":"text","id":1,"text":"…","ms":140}
//!                  {"type":"error","id":1|null,"message":"…"}
//! ```
//!
//! An error with a null id is the worker's own (no engine, no model, a
//! broken stream) and it exits after it. End of input stops the worker.

// The supervisor that starts the worker (`WorkerProcess`) isn't wired in yet.
#![allow(dead_code)]

use std::ffi::OsString;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use pi_rpc::remote::dictation::{Device, DictationSettings};
use serde_json::{Value, json};

use super::ffi;

/// The most audio one run carries: 30 minutes at 16 kHz.
pub const MAX_SAMPLES: usize = 16_000 * 60 * 30;
/// The longest request line the worker reads; a run header is far shorter.
const MAX_LINE: u64 = 64 * 1024;

const USAGE: &str = "usage: gentle-shell-server dictation-worker --native <dir> --model <file> \
                     [--device <json>] [--threads <n>]";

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
        ms: u64,
    },
    Text {
        id: u64,
        text: String,
        ms: u64,
    },
    Error {
        id: Option<u64>,
        message: String,
    },
    Devices(Vec<EngineDevice>),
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
        } => json!({"type": "run", "id": id, "samples": samples, "language": language}),
        Request::Devices => json!({"type": "devices"}),
    };
    format!("{value}\n")
}

/// A run: its header line, then `pcm` as little-endian f32.
pub fn encode_run(id: u64, language: Option<&str>, pcm: &[f32]) -> Vec<u8> {
    let header = encode_request(&Request::Run {
        id,
        samples: pcm.len(),
        language: language.map(String::from),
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
            Ok(Request::Run {
                id,
                samples,
                language: language.map(String::from),
            })
        }
        Some(other) => Err(format!("unknown request type {other:?}")),
        None => Err("unknown request type".into()),
    }
}

/// The next request on `input`, with a run's audio. A line that can't be
/// acted on comes back as [`Next::Rejected`]; an error means the stream
/// can't be trusted any more (audio cut short, a run too long to read, a
/// line with no end).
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
    let decoded = std::str::from_utf8(&line)
        .map_err(|_| "a request must be a JSON object".to_string())
        .and_then(decode_request);
    match decoded {
        Err(message) => Ok(Next::Rejected { id: None, message }),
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
        }) => {
            let mut bytes = vec![0; samples * 4];
            input.read_exact(&mut bytes)?;
            let pcm = bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|&sample| f32::from_le_bytes(sample))
                .collect();
            Ok(Next::Run { id, language, pcm })
        }
    }
}

/// `reply` as its line.
pub fn encode_reply(reply: &Reply) -> String {
    let value = match reply {
        Reply::Loaded {
            backend,
            device,
            ms,
        } => json!({"type": "loaded", "backend": backend, "device": device, "ms": ms}),
        Reply::Text { id, text, ms } => json!({"type": "text", "id": id, "text": text, "ms": ms}),
        Reply::Error { id, message } => json!({"type": "error", "id": id, "message": message}),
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
        Some("loaded") => match (text("backend"), text("device"), number("ms")) {
            (Some(backend), Some(device), Some(ms)) => Ok(Reply::Loaded {
                backend,
                device,
                ms,
            }),
            _ => Err("a loaded reply needs backend, device and ms".into()),
        },
        Some("text") => match (number("id"), text("text"), number("ms")) {
            (Some(id), Some(text), Some(ms)) => Ok(Reply::Text { id, text, ms }),
            _ => Err("a text reply needs id, text and ms".into()),
        },
        Some("error") => Ok(Reply::Error {
            id: number("id"),
            message: text("message").ok_or("an error reply needs a message")?,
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
}

impl WorkerArgs {
    /// The arguments after `dictation-worker`.
    fn parse(args: &[String]) -> Result<Self, String> {
        let (mut native, mut model) = (None, None);
        let (mut device, mut threads) = (Device::Auto, 0);
        let mut args = args.iter();
        while let Some(flag) = args.next() {
            let value = args.next().ok_or_else(|| format!("{flag} needs a value"))?;
            match flag.as_str() {
                "--native" => native = Some(PathBuf::from(value)),
                "--model" => model = Some(PathBuf::from(value)),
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
        })
    }

    /// The command line that starts a worker with these, after the program.
    fn to_args(&self) -> Vec<OsString> {
        vec![
            "dictation-worker".into(),
            "--native".into(),
            self.native.clone().into(),
            "--model".into(),
            self.model.clone().into(),
            "--device".into(),
            device_json(&self.device).into(),
            "--threads".into(),
            self.threads.to_string().into(),
        ]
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

/// `gentle-shell-server dictation-worker`: load the model and answer runs
/// on stdin and stdout until stdin ends. A failure is also told on stdout,
/// so the server can show why.
pub fn run_worker(args: &[String]) -> Result<()> {
    let args = WorkerArgs::parse(args).map_err(|message| anyhow!(message))?;
    let mut output = io::stdout().lock();
    let result = serve(&args, &mut io::stdin().lock(), &mut output);
    if let Err(error) = &result {
        let _ = send(
            &mut output,
            &Reply::Error {
                id: None,
                message: format!("{error:#}"),
            },
        );
    }
    result
}

/// Open the engine, tell the devices, load the model where `args` says,
/// then answer `input` on `output`.
fn serve(args: &WorkerArgs, input: &mut impl BufRead, output: &mut impl Write) -> Result<()> {
    let engine = ffi::Engine::open(&args.native)?;
    let devices = engine.devices()?;
    send(output, &Reply::Devices(devices.clone()))?;
    let gpu = match choose_device(&devices, &args.device).map_err(|message| anyhow!(message))? {
        Placement::Gpu(device) => Some(device.index),
        Placement::Cpu => None,
    };
    let started = Instant::now();
    let mut session = engine.load(&args.model, gpu, args.threads)?;
    send(
        output,
        &Reply::Loaded {
            backend: session.backend(),
            device: session.device(),
            ms: millis(started),
        },
    )?;
    answer(input, output, &devices, |pcm, language| {
        session.run(pcm, language)
    })?;
    Ok(())
}

/// Answer each request on `input` until it ends, transcribing runs with
/// `transcribe`.
fn answer(
    input: &mut impl BufRead,
    output: &mut impl Write,
    devices: &[EngineDevice],
    mut transcribe: impl FnMut(&[f32], Option<&str>) -> Result<String>,
) -> io::Result<()> {
    loop {
        let reply = match read_request(input)? {
            Next::End => return Ok(()),
            Next::Devices => Reply::Devices(devices.to_vec()),
            Next::Rejected { id, message } => Reply::Error { id, message },
            Next::Run { id, language, pcm } => {
                let started = Instant::now();
                match transcribe(&pcm, language.as_deref()) {
                    Ok(text) => Reply::Text {
                        id,
                        text,
                        ms: millis(started),
                    },
                    Err(error) => Reply::Error {
                        id: Some(id),
                        message: format!("{error:#}"),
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
    /// How long loading took.
    pub ms: u64,
}

/// One run's text and how long it took.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transcript {
    pub text: String,
    pub ms: u64,
}

/// A running worker with its model loaded, for the server. Dropping it
/// kills the worker, which frees the model.
pub struct WorkerProcess {
    child: Child,
    stdin: ChildStdin,
    replies: mpsc::Receiver<Reply>,
    next_id: u64,
    devices: Vec<EngineDevice>,
    loaded: Loaded,
}

impl WorkerProcess {
    /// Start a worker for the bundle in `native` and the model at `model`
    /// on `device`, and wait up to `timeout` for the model to load.
    pub fn spawn(native: &Path, model: &Path, device: &Device, timeout: Duration) -> Result<Self> {
        let program = std::env::current_exe()
            .context("could not find this program to start the dictation worker")?;
        let args = WorkerArgs {
            native: native.to_path_buf(),
            model: model.to_path_buf(),
            device: device.clone(),
            threads: match device {
                Device::Cpu(Some(threads)) => *threads,
                _ => 0,
            },
        };
        let mut command = pi_rpc::command(program);
        command.args(args.to_args());
        Self::start(command, timeout)
    }

    fn start(mut command: Command, timeout: Duration) -> Result<Self> {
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
        let mut worker = Self {
            child,
            stdin,
            replies,
            next_id: 0,
            devices: Vec::new(),
            loaded: Loaded::default(),
        };
        std::thread::Builder::new()
            .name("dictation-worker".into())
            .spawn(move || {
                for line in BufReader::new(stdout).lines() {
                    let Ok(line) = line else { break };
                    match decode_reply(&line) {
                        Ok(reply) => {
                            if sender.send(reply).is_err() {
                                break;
                            }
                        }
                        // Not the worker's: a driver writing to stdout.
                        Err(_) => eprintln!("dictation worker: {line}"),
                    }
                }
            })
            .context("could not read the dictation worker")?;
        let deadline = Instant::now() + timeout;
        loop {
            match worker.next_reply(deadline, "load the model")? {
                Reply::Devices(devices) => worker.devices = devices,
                Reply::Loaded {
                    backend,
                    device,
                    ms,
                } => {
                    worker.loaded = Loaded {
                        backend,
                        device,
                        ms,
                    };
                    return Ok(worker);
                }
                Reply::Error { message, .. } => bail!(message),
                Reply::Text { .. } => {}
            }
        }
    }

    /// The devices the engine found.
    pub fn devices(&self) -> &[EngineDevice] {
        &self.devices
    }

    /// Where the model was loaded, and how long it took.
    pub fn loaded(&self) -> &Loaded {
        &self.loaded
    }

    /// The text spoken in `pcm` (16 kHz mono), in `language` or the one the
    /// model detects, waiting at most `timeout`. A worker that doesn't
    /// answer in time is killed; it can't be used again.
    pub fn transcribe(
        &mut self,
        pcm: &[f32],
        language: Option<&str>,
        timeout: Duration,
    ) -> Result<Transcript> {
        if pcm.is_empty() {
            bail!("no audio to transcribe");
        }
        if pcm.len() > MAX_SAMPLES {
            bail!("at most {} minutes of audio", MAX_SAMPLES / 16_000 / 60);
        }
        self.next_id += 1;
        let id = self.next_id;
        let deadline = Instant::now() + timeout;
        let sent = self
            .stdin
            .write_all(&encode_run(id, language, pcm))
            .and_then(|()| self.stdin.flush());
        if let Err(error) = sent {
            self.stop();
            bail!("could not send the audio to the dictation worker: {error}");
        }
        loop {
            match self.next_reply(deadline, "transcribe")? {
                Reply::Text {
                    id: answered,
                    text,
                    ms,
                } if answered == id => return Ok(Transcript { text, ms }),
                Reply::Error {
                    id: Some(answered),
                    message,
                } if answered == id => bail!(message),
                // The worker's own failure; it is ending.
                Reply::Error { id: None, message } => bail!(message),
                Reply::Devices(devices) => self.devices = devices,
                _ => {}
            }
        }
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

    /// Kill the worker, if it still runs, and say how it ended.
    fn stop(&mut self) -> String {
        let _ = self.child.kill();
        match self.child.wait() {
            Ok(status) => status.to_string(),
            Err(error) => error.to_string(),
        }
    }
}

impl Drop for WorkerProcess {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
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
        let bytes = encode_run(7, Some("es"), &[0.5, -1.0]);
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
                pcm: vec![0.5, -1.0],
            }
        );
        assert_eq!(read_request(&mut input).unwrap(), Next::End);
    }

    #[test]
    fn runs_and_device_requests_follow_each_other_on_one_stream() {
        let mut stream = encode_run(1, None, &[0.25]);
        stream.extend_from_slice(encode_request(&Request::Devices).as_bytes());
        stream.extend_from_slice(&encode_run(2, None, &[0.0, 0.0, 1.0]));
        let mut input = io::Cursor::new(stream);
        assert_eq!(
            read_request(&mut input).unwrap(),
            Next::Run {
                id: 1,
                language: None,
                pcm: vec![0.25],
            }
        );
        assert_eq!(read_request(&mut input).unwrap(), Next::Devices);
        assert_eq!(
            read_request(&mut input).unwrap(),
            Next::Run {
                id: 2,
                language: None,
                pcm: vec![0.0, 0.0, 1.0],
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
        let mut short = encode_run(1, None, &[0.1, 0.2]);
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
                },
                json!({"type": "loaded", "backend": "vulkan", "device": "AMD Radeon RX 7800 XT", "ms": 812}),
            ),
            (
                Reply::Text {
                    id: 9,
                    text: "hola\nmundo".into(),
                    ms: 140,
                },
                json!({"type": "text", "id": 9, "text": "hola\nmundo", "ms": 140}),
            ),
            (
                Reply::Error {
                    id: Some(9),
                    message: "out of memory".into(),
                },
                json!({"type": "error", "id": 9, "message": "out of memory"}),
            ),
            (
                Reply::Error {
                    id: None,
                    message: "no model".into(),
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
                "a loaded reply needs backend, device and ms",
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
        let mut stream = encode_run(1, Some("es"), &[0.5, 0.5]);
        stream.extend_from_slice(b"nonsense\n");
        stream.extend_from_slice(encode_request(&Request::Devices).as_bytes());
        stream.extend_from_slice(&encode_run(2, None, &[0.0]));
        let mut output = Vec::new();
        let mut heard = Vec::new();
        answer(
            &mut io::Cursor::new(stream),
            &mut output,
            &devices,
            |pcm, language| {
                heard.push((pcm.to_vec(), language.map(String::from)));
                match language {
                    Some(language) => Ok(format!("{} samples in {language}", pcm.len())),
                    None => Err(anyhow!("the model stopped")),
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
            Reply::Error {
                id: None,
                message: rejected,
            },
            Reply::Devices(listed),
            Reply::Error {
                id: Some(2),
                message: failed,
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

    #[test]
    fn a_broken_stream_stops_the_worker() {
        let mut stream = encode_run(1, None, &[0.5, 0.5]);
        stream.truncate(stream.len() - 1);
        let error = answer(
            &mut io::Cursor::new(stream),
            &mut Vec::new(),
            &[],
            |_, _| Ok(String::new()),
        )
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
                r#"printf '%s\n' '{"type":"devices","devices":[{"id":"cpu:0","name":"CPU","description":"Test CPU","kind":"cpu","type":"cpu","memoryTotal":0}]}' 'a driver talking' '{"type":"loaded","backend":"cpu","device":"Test CPU","ms":5}'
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
            }
        );
        assert_eq!(worker.devices().len(), 1);
        assert_eq!(worker.devices()[0].description, "Test CPU");
        assert_eq!(
            worker
                .transcribe(&[0.1, 0.2], Some("es"), Duration::from_secs(10))
                .unwrap(),
            Transcript {
                text: "hola".into(),
                ms: 3,
            }
        );
        // The script is done: the next run finds it gone.
        let error = worker
            .transcribe(&[0.1], None, Duration::from_secs(10))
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
        };
        let mut input = encode_run(1, None, &pcm);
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
            Reply::Loaded { .. },
            Reply::Text { id: 1, .. },
            Reply::Devices(again),
        ] = replies.as_slice()
        else {
            panic!("unexpected replies: {replies:?}");
        };
        assert!(!devices.is_empty());
        assert_eq!(devices, again);
    }
}
