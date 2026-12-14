//! One app per user. Every build shares the same saved workspaces, so a
//! second launch hands its folder/prompt to the running app and exits.
//!
//! The running app listens on a loopback TCP port recorded, with a random
//! token, in `<data dir>/gentle-shell-gpui/instance.json` (mode 0600). A
//! launch that cannot reach a live listener becomes the primary.
//!
//! The commands agents run (`gentle-browser`, `gentle-device`, `gentle-open`,
//! `workspace`) reach the app that started the agent through the record it
//! names in [`AGENT_ENV`], not through the data folder the agent's own
//! environment implies: an agent home may have its own (Windows'
//! `%APPDATA%`).
//!
//! A `gentle-secret` request holds its connection open until the user
//! answers: the answer (maybe a secret) goes back on it and nowhere else,
//! and the connection closing (the command was killed) closes the dialog.

use std::ffi::OsString;
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use gentle_core::workspace_commands::{Command as WorkspaceCommand, Reply as WorkspaceReply};
use serde::{Deserialize, Serialize};

/// What a second launch asks the running app to do.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct OpenRequest {
    pub folder: Option<PathBuf>,
    pub prompt: Option<String>,
    /// A page to show in the in-app browser (`gentle-open`).
    #[serde(default)]
    pub url: Option<String>,
    /// `gentle-device`'s arguments, for the device panel.
    #[serde(default)]
    pub device: Option<Vec<String>>,
}

#[derive(Serialize, Deserialize)]
struct Record {
    port: u16,
    token: String,
    pid: u32,
}

#[derive(Serialize, Deserialize)]
struct Message {
    token: String,
    #[serde(default)]
    request: OpenRequest,
    /// A `gentle-browser` operation; answered with one JSON line instead
    /// of "ok".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    browser: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    workspace: Option<WorkspaceCommand>,
    /// A `gentle-secret` request; answered with one JSON line once the user
    /// answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    secret: Option<SecretAsk>,
    /// Whether a secret dialog is open (`gentle-screen screenshot` asks);
    /// answered with "1" or "0".
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    secret_status: bool,
}

#[derive(Serialize, Deserialize)]
struct SecretAsk {
    /// The `--secret` process: the app opens the dialog only over the
    /// conversation whose agent it descends from.
    pid: u32,
    request: serde_json::Value,
}

/// Secret dialogs open in this app; the app counts them as they open and
/// close.
pub static SECRET_DIALOGS_OPEN: AtomicUsize = AtomicUsize::new(0);

/// One open secret dialog in [`SECRET_DIALOGS_OPEN`], for as long as it
/// lives: dropping it (any way the dialog closes, its tab closing included)
/// takes it off the count.
pub struct OpenSecretDialog(());

impl OpenSecretDialog {
    pub fn start() -> Self {
        SECRET_DIALOGS_OPEN.fetch_add(1, Ordering::SeqCst);
        OpenSecretDialog(())
    }
}

impl Drop for OpenSecretDialog {
    fn drop(&mut self) {
        SECRET_DIALOGS_OPEN.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Numbers `gentle-secret` requests, whichever way they come (this
/// listener, or a server, this machine's or another's:
/// `Incoming::ServedSecret`), so two never share an id.
static NEXT_SECRET_ID: AtomicU64 = AtomicU64::new(1);

/// The id of a new `gentle-secret` request.
pub fn next_secret_id() -> u64 {
    NEXT_SECRET_ID.fetch_add(1, Ordering::Relaxed)
}

/// Tests that open secret dialogs or read [`SECRET_DIALOGS_OPEN`] hold it,
/// so a dialog open in one doesn't show in another's count.
#[cfg(test)]
pub(crate) static SECRET_COUNT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// What reaches the running app from a later launch or a command.
pub enum Incoming {
    Open(OpenRequest),
    Workspace {
        command: WorkspaceCommand,
        reply: std::sync::mpsc::Sender<WorkspaceReply>,
    },
    /// A `gentle-browser` operation and where its answer goes.
    Browser {
        op: serde_json::Value,
        reply: std::sync::mpsc::Sender<serde_json::Value>,
    },
    /// A `gentle-secret` request from process `pid`; `id` names it until
    /// it is answered or gone.
    Secret {
        id: u64,
        pid: u32,
        request: gentle_core::secret::Request,
        reply: mpsc::Sender<serde_json::Value>,
    },
    /// A `gentle-secret` request a server routed here by the asking agent's
    /// token: the tab following its `session` of `machine` (the key the app
    /// knows it by, `remote_machines::THIS_MACHINE` for this machine's own
    /// server) shows it.
    ServedSecret {
        id: u64,
        machine: String,
        session: String,
        request: gentle_core::secret::Request,
        reply: mpsc::Sender<serde_json::Value>,
    },
    /// The command behind secret request `id` ended before an answer, or
    /// another app answered it: close its dialog, nothing is returned.
    SecretGone {
        id: u64,
    },
}

pub enum Role {
    /// This process owns the app; requests from later launches arrive here.
    Primary(async_channel::Receiver<Incoming>),
    /// Another instance took the request; exit.
    Forwarded,
}

/// Set in the environment of every agent this app starts, to this app's
/// record (`instance.json`).
pub const AGENT_ENV: &str = "GENTLE_SHELL_GPUI_INSTANCE";

/// This app's record: what its own launch claims, and what its agents get
/// in [`AGENT_ENV`].
pub fn record_path() -> Option<PathBuf> {
    crate::shared::data_dir::app().map(|dir| dir.join("instance.json"))
}

/// The record of the app a command talks to: the data folder the user chose
/// (`GENTLE_SHELL_GPUI_DATA_DIR`), else the app that started the agent
/// running it, else this system's.
fn running_record() -> Option<PathBuf> {
    reached_record(
        crate::shared::data_dir::overridden(),
        std::env::var_os(AGENT_ENV),
        record_path(),
    )
}

fn reached_record(
    overridden: bool,
    inherited: Option<OsString>,
    own: Option<PathBuf>,
) -> Option<PathBuf> {
    match inherited {
        Some(path) if !overridden && !path.is_empty() => Some(PathBuf::from(path)),
        _ => own,
    }
}

/// Hand `request` to a running instance, or become the primary.
pub fn claim(request: &OpenRequest) -> Role {
    let Some(path) = record_path() else {
        return Role::Primary(async_channel::unbounded().1);
    };
    if forward(&path, request) {
        return Role::Forwarded;
    }
    match listen(&path) {
        Ok(rx) => Role::Primary(rx),
        // Never block the user from opening the app over the guard itself.
        Err(_) => Role::Primary(async_channel::unbounded().1),
    }
}

/// Hand `request` to the running app; false when none answers. Commands
/// (`gentle-device`, `gentle-open`) use it: they never become the app
/// themselves.
pub fn send(request: &OpenRequest) -> bool {
    running_record().is_some_and(|path| forward(&path, request))
}

/// The running app's address and token, or why they can't be read: a
/// missing record is told apart from one nothing answers at, since it
/// usually means the command looks in another data folder than the app.
fn read_record(path: &Path) -> Result<Record, String> {
    let unreadable = |error: &dyn std::fmt::Display| {
        format!(
            "can't read the Gentle Shell app's record {}: {error}",
            path.display()
        )
    };
    let raw = std::fs::read_to_string(path).map_err(|error| match error.kind() {
        ErrorKind::NotFound => format!(
            "no Gentle Shell app is recorded at {}: it isn't running, or it keeps its data \
             in another folder (set GENTLE_SHELL_GPUI_DATA_DIR to that folder)",
            path.display()
        ),
        _ => unreadable(&error),
    })?;
    serde_json::from_str(&raw).map_err(|error| unreadable(&error))
}

/// The running app's address and token, if one is recorded.
fn record(path: &Path) -> Option<Record> {
    read_record(path).ok()
}

fn forward(path: &Path, request: &OpenRequest) -> bool {
    let Some(record) = record(path) else {
        return false;
    };
    let addr = SocketAddr::from(([127, 0, 0, 1], record.port));
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(400)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let message = Message {
        token: record.token,
        request: request.clone(),
        browser: None,
        workspace: None,
        secret: None,
        secret_status: false,
    };
    let Ok(mut line) = serde_json::to_vec(&message) else {
        return false;
    };
    line.push(b'\n');
    if stream.write_all(&line).is_err() {
        return false;
    }
    // The primary acknowledges with "ok" once it accepted the token.
    let mut reply = String::new();
    BufReader::new(stream).read_line(&mut reply).is_ok() && reply.trim() == "ok"
}

/// Hand a `gentle-browser` operation to the running app and wait up to
/// `timeout` for its answer.
pub fn browser(op: &serde_json::Value, timeout: Duration) -> Result<serde_json::Value, String> {
    let path = running_record().ok_or_else(|| {
        "this system has no data folder to find the Gentle Shell app in; \
         set GENTLE_SHELL_GPUI_DATA_DIR to the app's data folder"
            .to_string()
    })?;
    browser_at(&path, op, timeout)
}

fn browser_at(
    path: &Path,
    op: &serde_json::Value,
    timeout: Duration,
) -> Result<serde_json::Value, String> {
    let record = read_record(path)?;
    let addr = SocketAddr::from(([127, 0, 0, 1], record.port));
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(400))
        .map_err(|_| "the Gentle Shell app isn't running".to_string())?;
    let _ = stream.set_read_timeout(Some(timeout));
    let message = Message {
        token: record.token,
        request: OpenRequest::default(),
        browser: Some(op.clone()),
        workspace: None,
        secret: None,
        secret_status: false,
    };
    let mut line = serde_json::to_vec(&message).map_err(|e| e.to_string())?;
    line.push(b'\n');
    stream.write_all(&line).map_err(|e| e.to_string())?;
    let mut reply = String::new();
    BufReader::new(stream)
        .read_line(&mut reply)
        .map_err(|_| "the app didn't answer in time".to_string())?;
    serde_json::from_str(reply.trim()).map_err(|_| "the app didn't answer".to_string())
}

/// Hand a `gentle-secret` request from this process to the running app and
/// wait for its answer: as long as the user takes for `ask` and `confirm`.
/// A failure is the `{"error"}` answer to print: `no_app` when no app took
/// the request, `closed` when the app took it and went away before
/// answering (it quit), `timeout` when it took it and didn't answer within
/// the wait (`capabilities`' 10 s).
pub fn secret(request: &serde_json::Value) -> Result<serde_json::Value, serde_json::Value> {
    let path = running_record().ok_or_else(|| {
        gentle_core::secret::error(
            "no_app",
            "this system has no data folder to find the Gentle Shell app in; \
             set GENTLE_SHELL_GPUI_DATA_DIR to the app's data folder",
        )
    })?;
    secret_at(&path, request)
}

/// What the app writes on a secret request's connection once it has handed
/// the request to its window (before the user answers).
const SECRET_ACCEPTED: &[u8] = b"{\"accepted\":true}\n";

fn secret_at(
    path: &Path,
    request: &serde_json::Value,
) -> Result<serde_json::Value, serde_json::Value> {
    // Only `capabilities` answers without the user.
    let capabilities = request["op"] == "capabilities";
    secret_within(path, request, capabilities.then(|| Duration::from_secs(10)))
}

/// [`secret_at`], waiting at most `wait` (None: as long as it takes) for
/// each line the app writes.
fn secret_within(
    path: &Path,
    request: &serde_json::Value,
    wait: Option<Duration>,
) -> Result<serde_json::Value, serde_json::Value> {
    use gentle_core::secret::{error, read_line_wiped, wipe_bytes};
    let record = read_record(path).map_err(|e| error("no_app", e))?;
    let addr = SocketAddr::from(([127, 0, 0, 1], record.port));
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(400))
        .map_err(|_| error("no_app", "the Gentle Shell app isn't running"))?;
    let _ = stream.set_read_timeout(wait);
    let message = Message {
        token: record.token,
        request: OpenRequest::default(),
        browser: None,
        workspace: None,
        secret: Some(SecretAsk {
            pid: std::process::id(),
            request: request.clone(),
        }),
        secret_status: false,
    };
    let mut line = serde_json::to_vec(&message).map_err(|e| error("bad_request", e.to_string()))?;
    line.push(b'\n');
    stream
        .write_all(&line)
        .map_err(|e| error("no_app", e.to_string()))?;
    // The app says it has the request, then answers once the user does. The
    // connection ending after that means the app went away (it quit), and
    // the wait running out that it is too slow; before it, that no app took
    // it (an older one answers an Open request's "ok"). The line is read
    // into a buffer of ours, wiped once parsed: no reader keeps a copy.
    let mut line = Vec::with_capacity(4096);
    let mut accepted = false;
    loop {
        let read = read_line_wiped(&mut stream, &mut line);
        if matches!(read, Ok(n) if n > 0) && !accepted && line == SECRET_ACCEPTED {
            accepted = true;
            continue;
        }
        let answer = match read {
            Ok(n) if n > 0 => serde_json::from_slice(&line).ok(),
            _ => None,
        };
        wipe_bytes(line);
        return answer.ok_or_else(|| match read {
            Err(e) if accepted && timed_out(e.kind()) => {
                error("timeout", "the app didn't answer in time")
            }
            _ if accepted => error("closed", "the app closed before the user answered"),
            _ => error(
                "no_app",
                "the app didn't answer (an app older than gentle-secret can't)",
            ),
        });
    }
}

/// Whether a read failed because its timeout ran out (`WouldBlock` on Unix,
/// `TimedOut` on Windows).
fn timed_out(kind: ErrorKind) -> bool {
    matches!(kind, ErrorKind::WouldBlock | ErrorKind::TimedOut)
}

/// Whether the running app shows a secret dialog, as `gentle-screen
/// screenshot` learns it (it refuses unless [`SecretDialogs::None`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretDialogs {
    /// No app recorded or listening, or one that clearly said none is open.
    None,
    /// The app said one is open.
    Open,
    /// An app took the question but gave no clear answer (none in time, a
    /// hang-up, a malformed one: a stalled app, one older than
    /// `gentle-secret`, or a stale record's port now someone else's).
    Unverified,
}

/// Whether the running app shows a secret dialog (`gentle-screen
/// screenshot` refuses while it does, or can't tell).
pub fn secret_dialogs() -> SecretDialogs {
    running_record().map_or(SecretDialogs::None, |path| secret_dialogs_at(&path))
}

/// Fails closed: [`SecretDialogs::None`] only when no app is recorded at
/// `path`, none takes the connection (refused, or a stale record's port
/// timing out), or it answers a clear "0". Once an app took it, anything
/// else but "1" is [`SecretDialogs::Unverified`], which refuses as well, so
/// a stalled or broken app never lets a picture through. The trade-off: an
/// app older than `gentle-secret` takes the probe for an Open request (it
/// answers "ok" and may bring its window forward), so screenshots refuse
/// until it is updated.
fn secret_dialogs_at(path: &Path) -> SecretDialogs {
    let Some(record) = record(path) else {
        return SecretDialogs::None;
    };
    let addr = SocketAddr::from(([127, 0, 0, 1], record.port));
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(400)) else {
        return SecretDialogs::None;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
    let message = Message {
        token: record.token,
        request: OpenRequest::default(),
        browser: None,
        workspace: None,
        secret: None,
        secret_status: true,
    };
    let Ok(mut line) = serde_json::to_vec(&message) else {
        return SecretDialogs::Unverified;
    };
    line.push(b'\n');
    if stream.write_all(&line).is_err() {
        return SecretDialogs::Unverified;
    }
    let mut reply = String::new();
    match BufReader::new(stream)
        .read_line(&mut reply)
        .map(|_| reply.trim())
    {
        Ok("0") => SecretDialogs::None,
        Ok("1") => SecretDialogs::Open,
        _ => SecretDialogs::Unverified,
    }
}

/// None means no connection was made; an error after connecting must not be retried.
pub fn workspace(command: &WorkspaceCommand) -> Result<Option<WorkspaceReply>, String> {
    let Some(path) = running_record() else {
        return Ok(None);
    };
    workspace_at(&path, command)
}

fn workspace_at(path: &Path, command: &WorkspaceCommand) -> Result<Option<WorkspaceReply>, String> {
    let Some(record) = record(path) else {
        return Ok(None);
    };
    let addr = SocketAddr::from(([127, 0, 0, 1], record.port));
    let mut stream = match TcpStream::connect_timeout(&addr, Duration::from_millis(400)) {
        Ok(stream) => stream,
        Err(error) => {
            // A closed app leaves its instance record behind. On Windows
            // connecting to that port may time out instead of being refused.
            // Never start a second app if the recorded owner is still alive.
            if unavailable_endpoint(error.kind()) && !owner_is_running(record.pid) {
                return Ok(None);
            }
            return Err(format!("Could not reach Desktop: {error}"));
        }
    };
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .map_err(|e| e.to_string())?;
    stream
        .set_write_timeout(Some(Duration::from_secs(2)))
        .map_err(|e| e.to_string())?;
    let message = Message {
        token: record.token,
        request: OpenRequest::default(),
        browser: None,
        workspace: Some(command.clone()),
        secret: None,
        secret_status: false,
    };
    let mut line = serde_json::to_vec(&message).map_err(|e| e.to_string())?;
    line.push(b'\n');
    stream
        .write_all(&line)
        .map_err(|e| format!("Request outcome unknown: {e}"))?;
    let mut reply = String::new();
    BufReader::new(stream)
        .read_line(&mut reply)
        .map_err(|e| format!("Request outcome unknown: {e}"))?;
    serde_json::from_str(&reply).map(Some).map_err(|_| {
        "Desktop did not return a workspace reply; check its state and version before retrying."
            .into()
    })
}

fn unavailable_endpoint(kind: std::io::ErrorKind) -> bool {
    matches!(
        kind,
        std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::TimedOut
    )
}

fn owner_is_running(pid: u32) -> bool {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

    let pid = Pid::from_u32(pid);
    let mut system = System::new();
    system.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), ProcessRefreshKind::new());
    system.process(pid).is_some()
}

fn listen(path: &Path) -> std::io::Result<async_channel::Receiver<Incoming>> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let port = listener.local_addr()?.port();
    let token = new_token();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let body = serde_json::to_string(&Record {
        port,
        token: token.clone(),
        pid: std::process::id(),
    })?;
    let temp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    std::fs::write(&temp, body)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(0o600))?;
    }
    std::fs::rename(&temp, path)?;

    let (tx, rx) = async_channel::unbounded();
    std::thread::Builder::new()
        .name("single-instance".into())
        .spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut line = String::new();
                if BufReader::new(&stream).read_line(&mut line).is_err() {
                    continue;
                }
                let Ok(message) = serde_json::from_str::<Message>(&line) else {
                    continue;
                };
                if message.token != token {
                    continue;
                }
                if message.secret_status {
                    let open = SECRET_DIALOGS_OPEN.load(Ordering::SeqCst) > 0;
                    let _ = stream.write_all(if open { b"1\n" } else { b"0\n" });
                    continue;
                }
                if let Some(ask) = message.secret {
                    // Waits for the user: answered on a thread of its own.
                    let id = next_secret_id();
                    let tx = tx.clone();
                    let _ = std::thread::Builder::new()
                        .name("secret-op".into())
                        .spawn(move || answer_secret(stream, id, ask, &tx));
                    continue;
                }
                if let Some(command) = message.workspace {
                    let tx = tx.clone();
                    let _ = std::thread::Builder::new()
                        .name("workspace-op".into())
                        .spawn(move || answer_workspace(stream, command, &tx));
                    continue;
                }
                if let Some(op) = message.browser {
                    // An operation may wait (for the page, or for the user to
                    // pick an element): answered on a thread of its own.
                    let tx = tx.clone();
                    let _ = std::thread::Builder::new()
                        .name("browser-op".into())
                        .spawn(move || answer_browser(stream, op, &tx));
                    continue;
                }
                let _ = stream.write_all(b"ok\n");
                if tx.send_blocking(Incoming::Open(message.request)).is_err() {
                    return;
                }
            }
        })?;
    Ok(rx)
}

fn answer_workspace(
    mut stream: TcpStream,
    command: WorkspaceCommand,
    tx: &async_channel::Sender<Incoming>,
) {
    let (reply, answer) = std::sync::mpsc::channel();
    let result = if tx
        .send_blocking(Incoming::Workspace { command, reply })
        .is_err()
    {
        Err("The app is closing".into())
    } else {
        answer
            .recv_timeout(Duration::from_secs(25))
            .unwrap_or_else(|_| {
                Err("Request outcome unknown; check the workspace before retrying".into())
            })
    };
    if let Ok(mut line) = serde_json::to_vec(&result) {
        line.push(b'\n');
        let _ = stream.write_all(&line);
    }
}

/// Hand `op` to the app and write its answer back as one JSON line.
fn answer_browser(
    mut stream: TcpStream,
    op: serde_json::Value,
    tx: &async_channel::Sender<Incoming>,
) {
    let (reply, answer) = std::sync::mpsc::channel();
    let wait = gentle_core::browser::answer_within(&op);
    let answer = if tx.send_blocking(Incoming::Browser { op, reply }).is_err() {
        gentle_core::browser::error("closed", "the app is closing")
    } else {
        answer.recv_timeout(wait).unwrap_or_else(|_| {
            gentle_core::browser::error("timeout", "the app didn't answer in time")
        })
    };
    let mut line = answer.to_string();
    line.push('\n');
    let _ = stream.write_all(line.as_bytes());
}

/// Hand secret request `id` to the app and write its answer back as one JSON
/// line, or tell the app the command is gone if its connection closes first.
fn answer_secret(
    mut stream: TcpStream,
    id: u64,
    ask: SecretAsk,
    tx: &async_channel::Sender<Incoming>,
) {
    use gentle_core::secret::{Request, answer_line, error, wipe_answer, wipe_bytes};
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    let mut answer = match Request::parse(&ask.request.to_string()) {
        Err(message) => error("bad_request", message),
        Ok(request) => {
            let (reply, answers) = mpsc::channel();
            let asked = Incoming::Secret {
                id,
                pid: ask.pid,
                request,
                reply,
            };
            if tx.send_blocking(asked).is_err() {
                error("closed", "the app is closing")
            } else {
                // The command can now tell the app quitting (`closed`) from
                // no app taking the request (`no_app`).
                let _ = stream.write_all(SECRET_ACCEPTED);
                match wait_for_answer(&stream, &answers) {
                    Some(answer) => answer,
                    None => {
                        let _ = tx.send_blocking(Incoming::SecretGone { id });
                        // An answer given as the command ended goes nowhere.
                        while let Ok(mut late) = answers.try_recv() {
                            wipe_answer(&mut late);
                        }
                        return;
                    }
                }
            }
        }
    };
    // Serialized once into a buffer sized up front, so no reallocation
    // leaves a copy of the value behind.
    let line = answer_line(&answer);
    let _ = stream.write_all(&line);
    wipe_answer(&mut answer);
    wipe_bytes(line);
}

/// The app's answer, or None when the command that asked went away first.
fn wait_for_answer(
    stream: &TcpStream,
    answers: &mpsc::Receiver<serde_json::Value>,
) -> Option<serde_json::Value> {
    loop {
        match answers.recv_timeout(Duration::from_millis(250)) {
            Ok(answer) => return Some(answer),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Some(gentle_core::secret::error(
                    "closed",
                    "the app closed the dialog without answering",
                ));
            }
            Err(mpsc::RecvTimeoutError::Timeout) if peer_gone(stream) => return None,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
}

/// Whether the other end closed the connection: the command sends nothing
/// after its request, so a read that would return end-of-stream (or fail)
/// means it ended.
fn peer_gone(stream: &TcpStream) -> bool {
    if stream.set_nonblocking(true).is_err() {
        return false;
    }
    let mut byte = [0u8; 1];
    let gone = match stream.peek(&mut byte) {
        Ok(0) => true,
        Ok(_) => false,
        Err(error) => !matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted),
    };
    let _ = stream.set_nonblocking(false);
    gone
}

/// 128 random bits from the OS clock, pid and address-space layout; enough
/// to keep other local programs from steering the app by guessing.
fn new_token() -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher as _, Hasher as _};
    let mut out = String::new();
    for salt in 0..2u64 {
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u64(salt);
        hasher.write_u128(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos(),
        );
        hasher.write_u32(std::process::id());
        out.push_str(&format!("{:016x}", hasher.finish()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{Incoming, OpenRequest, forward, listen};

    #[test]
    fn stale_workspace_endpoint_can_be_refused_or_time_out() {
        use std::io::ErrorKind;

        assert!(super::unavailable_endpoint(ErrorKind::ConnectionRefused));
        assert!(super::unavailable_endpoint(ErrorKind::TimedOut));
        assert!(!super::unavailable_endpoint(ErrorKind::PermissionDenied));
        assert!(super::owner_is_running(std::process::id()));
    }

    #[test]
    fn workspace_request_waits_for_real_reply() {
        use gentle_core::workspace_commands::{Command, Output};
        let path = std::env::temp_dir()
            .join(format!("gs-workspace-ipc-test-{}", std::process::id()))
            .join("instance.json");
        let rx = listen(&path).unwrap();
        let client_path = path.clone();
        let client = std::thread::spawn(move || super::workspace_at(&client_path, &Command::List));
        match rx.recv_blocking().unwrap() {
            Incoming::Workspace { command, reply } => {
                assert_eq!(command, Command::List);
                reply.send(Ok(Output::Workspaces(Vec::new()))).unwrap();
            }
            _ => panic!("expected workspace request"),
        }
        assert_eq!(
            client.join().unwrap().unwrap(),
            Some(Ok(Output::Workspaces(Vec::new())))
        );
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    fn secret_test_path(name: &str) -> std::path::PathBuf {
        std::env::temp_dir()
            .join(format!("gs-secret-{name}-test-{}", std::process::id()))
            .join("instance.json")
    }

    #[test]
    fn a_secret_answer_reaches_only_the_command_that_asked() {
        use gentle_core::secret::{Request, answered};
        let path = secret_test_path("ask");
        let rx = listen(&path).unwrap();
        let client_path = path.clone();
        let request = serde_json::json!({"op": "ask", "title": "Secret requested"});
        let client = std::thread::spawn(move || super::secret_at(&client_path, &request));
        match rx.recv_blocking().unwrap() {
            Incoming::Secret {
                pid,
                request,
                reply,
                ..
            } => {
                assert_eq!(pid, std::process::id());
                assert!(matches!(request, Request::Ask(ask) if ask.title == "Secret requested"));
                reply.send(answered("canary", true)).unwrap();
            }
            _ => panic!("expected a secret request"),
        }
        assert_eq!(
            client.join().unwrap().unwrap().to_string(),
            r#"{"ok":{"value":"canary","toggle":true}}"#
        );
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn capabilities_go_to_the_app_which_checks_the_asking_process() {
        use gentle_core::secret::{Request, capabilities};
        let path = secret_test_path("capabilities");
        let rx = listen(&path).unwrap();
        let client_path = path.clone();
        let client = std::thread::spawn(move || {
            super::secret_at(&client_path, &serde_json::json!({"op": "capabilities"}))
        });
        match rx.recv_blocking().unwrap() {
            Incoming::Secret {
                pid,
                request,
                reply,
                ..
            } => {
                assert_eq!(pid, std::process::id());
                assert_eq!(request, Request::Capabilities);
                reply.send(capabilities()).unwrap();
            }
            _ => panic!("expected a secret request"),
        }
        assert_eq!(client.join().unwrap().unwrap(), capabilities());
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_bad_secret_request_is_answered_without_the_app() {
        let path = secret_test_path("bad");
        let rx = listen(&path).unwrap();
        let answer = super::secret_at(&path, &serde_json::json!({"op": "eval"})).unwrap();
        assert_eq!(answer["error"]["kind"], "bad_request", "{answer}");
        assert!(rx.try_recv().is_err(), "nothing reached the app");
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn secret_ids_never_repeat_whichever_way_a_request_came() {
        // A request of this machine's server takes its id from the same
        // counter the instance listener numbers its own requests with.
        let path = secret_test_path("ids");
        let requests = listen(&path).unwrap();
        let asked = std::thread::spawn({
            let path = path.clone();
            move || super::secret_at(&path, &serde_json::json!({"op": "capabilities"}))
        });
        let served = super::next_secret_id();
        let id = match requests.recv_blocking().unwrap() {
            Incoming::Secret { id, reply, .. } => {
                let _ = reply.send(gentle_core::secret::capabilities());
                id
            }
            _ => panic!("expected a secret request"),
        };
        let _ = asked.join();
        assert_ne!(id, served);
        assert!(super::next_secret_id() > id.max(served));
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_secret_command_that_ends_closes_its_dialog() {
        use std::io::Write as _;
        let path = secret_test_path("gone");
        let rx = listen(&path).unwrap();
        let record = super::read_record(&path).unwrap();
        let mut stream = std::net::TcpStream::connect(("127.0.0.1", record.port)).unwrap();
        let message = serde_json::json!({
            "token": record.token,
            "secret": {"pid": 1, "request": {"op": "ask", "title": "t"}},
        });
        stream.write_all(format!("{message}\n").as_bytes()).unwrap();
        let (asked, _reply) = match rx.recv_blocking().unwrap() {
            Incoming::Secret { id, reply, .. } => (id, reply),
            _ => panic!("expected a secret request"),
        };
        // The command is killed (agent abort) while the dialog is open.
        drop(stream);
        match rx.recv_blocking().unwrap() {
            Incoming::SecretGone { id } => assert_eq!(id, asked),
            _ => panic!("expected the secret request to be gone"),
        }
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn the_app_tells_whether_a_secret_dialog_is_open() {
        let _count = super::SECRET_COUNT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        use super::{SecretDialogs, secret_dialogs_at};
        let path = secret_test_path("status");
        let _rx = listen(&path).unwrap();
        assert_eq!(secret_dialogs_at(&path), SecretDialogs::None);
        let dialog = super::OpenSecretDialog::start();
        let open = secret_dialogs_at(&path);
        drop(dialog);
        assert_eq!(open, SecretDialogs::Open);
        // A dialog closing takes itself off the count.
        assert_eq!(secret_dialogs_at(&path), SecretDialogs::None);
        // No app answering means no dialog.
        std::fs::write(&path, REFUSED_RECORD).unwrap();
        assert_eq!(secret_dialogs_at(&path), SecretDialogs::None);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    /// A fake app at `path` on a listener of its own: `serve` gets each
    /// connection (with its request line read), if any.
    fn fake_app(
        path: &std::path::Path,
        serve: Option<fn(std::net::TcpStream)>,
    ) -> std::net::TcpListener {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, format!(r#"{{"port":{port},"token":"x","pid":1}}"#)).unwrap();
        if let Some(serve) = serve {
            let accepting = listener.try_clone().unwrap();
            std::thread::spawn(move || {
                for stream in accepting.incoming().flatten() {
                    let mut line = String::new();
                    let _ = std::io::BufRead::read_line(
                        &mut std::io::BufReader::new(&stream),
                        &mut line,
                    );
                    serve(stream);
                }
            });
        }
        listener
    }

    /// A record whose port nothing listens on: port 1 (tcpmux) is
    /// privileged, so no test (and no unprivileged program) can be bound to
    /// it, unlike a port a test just let go of.
    const REFUSED_RECORD: &str = r#"{"port":1,"token":"x","pid":1}"#;

    /// R1/R3-001/R4-001/R4-004: once an app took the connection, anything
    /// but a clear "no dialog" refuses, so a stalled, older or broken app
    /// never lets a screenshot through; it is told apart from a dialog
    /// really open, so the refusal says which.
    #[test]
    fn the_screenshot_guard_fails_closed_once_an_app_is_reached() {
        use super::{SecretDialogs, secret_dialogs_at};
        use std::io::Write as _;
        let path = secret_test_path("fail-closed");
        // Its accept loop stalled: bound and connected (the kernel accepts
        // for it), never answered.
        let _stalled = fake_app(&path, None);
        assert_eq!(
            secret_dialogs_at(&path),
            SecretDialogs::Unverified,
            "no answer"
        );
        // An older app takes the probe for an Open request and says "ok".
        let _older = fake_app(
            &path,
            Some(|mut s| {
                let _ = s.write_all(b"ok\n");
            }),
        );
        assert_eq!(
            secret_dialogs_at(&path),
            SecretDialogs::Unverified,
            "malformed"
        );
        // It hangs up without a word.
        let _hangs_up = fake_app(&path, Some(drop));
        assert_eq!(
            secret_dialogs_at(&path),
            SecretDialogs::Unverified,
            "hang-up"
        );
        // A clear "yes" is a dialog open.
        let _yes = fake_app(
            &path,
            Some(|mut s| {
                let _ = s.write_all(b"1\n");
            }),
        );
        assert_eq!(secret_dialogs_at(&path), SecretDialogs::Open);
        // A clear "no" is the only way through.
        let _no = fake_app(
            &path,
            Some(|mut s| {
                let _ = s.write_all(b"0\n");
            }),
        );
        assert_eq!(secret_dialogs_at(&path), SecretDialogs::None);
        // Nothing listening (refused) or nothing recorded: no app, no dialog.
        std::fs::write(&path, REFUSED_RECORD).unwrap();
        assert_eq!(secret_dialogs_at(&path), SecretDialogs::None, "refused");
        std::fs::remove_file(&path).unwrap();
        assert_eq!(secret_dialogs_at(&path), SecretDialogs::None, "no record");
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    /// L8: an app that took the request and then went away (it quit while
    /// the user was being asked) is `closed`; one that never took it is
    /// `no_app`.
    #[test]
    fn a_secret_request_tells_an_app_that_left_from_no_app() {
        use std::io::Write as _;
        let ask = serde_json::json!({"op": "ask", "title": "t"});
        let kind = |answer: Result<serde_json::Value, serde_json::Value>| {
            answer.unwrap_err()["error"]["kind"]
                .as_str()
                .unwrap()
                .to_string()
        };
        let path = secret_test_path("left");
        let _quit = fake_app(
            &path,
            Some(|mut s| {
                let _ = s.write_all(super::SECRET_ACCEPTED);
            }),
        );
        assert_eq!(kind(super::secret_at(&path, &ask)), "closed");
        let _older = fake_app(
            &path,
            Some(|mut s| {
                let _ = s.write_all(b"ok\n");
            }),
        );
        assert_eq!(kind(super::secret_at(&path, &ask)), "no_app");
        let _hangs_up = fake_app(&path, Some(drop));
        assert_eq!(kind(super::secret_at(&path, &ask)), "no_app");
        std::fs::remove_file(&path).unwrap();
        assert_eq!(kind(super::secret_at(&path, &ask)), "no_app");
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    /// R4-003: an app that took the request and then says nothing within
    /// the wait (`capabilities`' 10 s) is a `timeout`, not `closed`; one
    /// that hangs up after taking it is `closed`.
    #[test]
    fn a_secret_request_tells_an_app_too_slow_from_one_that_left() {
        let caps = serde_json::json!({"op": "capabilities"});
        let wait = Some(std::time::Duration::from_millis(200));
        let path = secret_test_path("slow");
        let _slow = fake_app(
            &path,
            Some(|mut s| {
                use std::io::Write as _;
                let _ = s.write_all(super::SECRET_ACCEPTED);
                // Holds the connection open past the wait.
                std::thread::sleep(std::time::Duration::from_secs(2));
            }),
        );
        let answer = super::secret_within(&path, &caps, wait).unwrap_err();
        assert_eq!(answer["error"]["kind"], "timeout", "{answer}");
        assert_eq!(
            answer["error"]["message"], "the app didn't answer in time",
            "{answer}"
        );
        let _left = fake_app(
            &path,
            Some(|mut s| {
                use std::io::Write as _;
                let _ = s.write_all(super::SECRET_ACCEPTED);
            }),
        );
        let answer = super::secret_within(&path, &caps, wait).unwrap_err();
        assert_eq!(answer["error"]["kind"], "closed", "{answer}");
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn second_launch_is_forwarded_to_the_primary() {
        let path = std::env::temp_dir()
            .join(format!("gs-instance-test-{}", std::process::id()))
            .join("instance.json");
        let rx = listen(&path).expect("primary listens");
        let request = OpenRequest {
            folder: Some("/tmp".into()),
            prompt: Some("hola".into()),
            url: None,
            device: None,
        };
        assert!(forward(&path, &request), "a live primary accepts");
        match rx.recv_blocking().unwrap() {
            Incoming::Open(received) => assert_eq!(received, request),
            Incoming::Browser { .. }
            | Incoming::Workspace { .. }
            | Incoming::Secret { .. }
            | Incoming::ServedSecret { .. }
            | Incoming::SecretGone { .. } => {
                panic!("an open request arrives as Open")
            }
        }

        // A record pointing at a dead listener means "become primary".
        std::fs::write(&path, r#"{"port":1,"token":"x","pid":1}"#).unwrap();
        assert!(!forward(&path, &request));
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn browser_tells_a_missing_record_from_an_app_that_does_not_answer() {
        let dir =
            std::env::temp_dir().join(format!("gs-browser-record-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("instance.json");
        let op = serde_json::json!({ "op": "tabs" });
        let wait = std::time::Duration::from_secs(1);

        let missing = super::browser_at(&path, &op, wait).unwrap_err();
        assert!(
            missing.contains("no Gentle Shell app is recorded at"),
            "{missing}"
        );
        assert!(missing.contains("GENTLE_SHELL_GPUI_DATA_DIR"), "{missing}");

        std::fs::write(&path, "not json").unwrap();
        let unreadable = super::browser_at(&path, &op, wait).unwrap_err();
        assert!(
            unreadable.starts_with("can't read the Gentle Shell app's record"),
            "{unreadable}"
        );

        std::fs::write(&path, r#"{"port":1,"token":"x","pid":1}"#).unwrap();
        let silent = super::browser_at(&path, &op, wait).unwrap_err();
        assert_eq!(silent, "the Gentle Shell app isn't running");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn commands_reach_the_app_that_started_their_agent_unless_told_otherwise() {
        use super::reached_record;
        let own = Some(std::path::PathBuf::from("own/instance.json"));
        let app = Some("app/instance.json".into());
        assert_eq!(
            reached_record(false, app.clone(), own.clone()),
            Some("app/instance.json".into())
        );
        // A data folder the user set for the command wins.
        assert_eq!(reached_record(true, app, own.clone()), own);
        assert_eq!(reached_record(false, Some("".into()), own.clone()), own);
        assert_eq!(reached_record(false, None, own.clone()), own);
    }
}
