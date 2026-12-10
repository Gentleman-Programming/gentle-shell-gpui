//! The server proper: agent sessions with no window, served to clients over
//! the session relay (`pi_rpc::remote::relay`).
//!
//! A session is one `gentle-shell --mode rpc` the server started in a
//! folder a client chose (`open`). It runs until a client closes it, its
//! agent exits or the server stops; clients come and go meanwhile. The
//! server is the only reader of each agent's stream: it keeps the dialogs
//! the agent is waiting on (so the first answer, from any client, wins and
//! one that times out is resolved for everyone) and logs its stderr.
//!
//! Clients attach the way devices attach to a window's tab: a tap on the
//! agent's records (`PiProcess::tap`), a snapshot made of `get_messages`
//! and `get_state`, then every record in order, each through a forwarder
//! thread per attachment that never makes the agent or another client
//! wait. A client [`BACKLOG`] records behind is dropped. Requests go to the
//! agent with ids it numbers itself (`PiProcess::relay`), and each response
//! goes back to its client under the client's id.
//!
//! Who may connect is who can open its local endpoint (`local.rs`): a
//! socket in a folder that is the owner's alone, or on Windows a loopback
//! port whose token only the owner can read. SSH clients arrive through
//! `stdio` as that same account. With `--tailnet`, or switched on from
//! this machine (`tailnet`), the server also listens on its machine's
//! tailnet addresses and lets in whom the machine's Tailscale says the
//! caller is, when [`crate::tailnet`]'s policy allows it. A client admitted
//! as the machine's owner (this machine's programs, SSH, a paired device,
//! the owner over the tailnet) may also run a program here ([`crate::exec`])
//! and, on Unix, open a terminal here ([`crate::terminal`]), read this
//! machine's Engram the way the app's Memory does ([`crate::engram`]), and
//! list and read its files, read-only, the way the app's Files does
//! ([`crate::files`]), and sign in to model providers here, on this
//! machine's `auth.json`, the way the app's Sign in does ([`crate::login`]);
//! anyone else is refused all of them
//! ([`Via::runs_programs`]). Made host
//! (`make_host`), it keeps the owner's machine list ([`crate::role`]),
//! keeps those machines connected ([`crate::hub`]) and, switched on
//! (`--web`, or `web` from this machine), serves the phone on loopback
//! ([`crate::web`]).

use std::collections::{HashMap, HashSet};
use std::net::TcpListener;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak, mpsc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, bail};
use pi_rpc::remote::pane::PaneOp;
use pi_rpc::remote::relay::{self as wire, Activity, DeviceMessage, Launch, SessionInfo};
use pi_rpc::remote::{Connection, Stream, plain};
use pi_rpc::{Incoming, LaunchSpec, PiProcess, UiAnswer, UiRequest};
use serde_json::{Value, json};

use crate::activations;
use crate::assignments::{self, Outcome, Run};
use crate::hub::Hub;
use crate::local;
use crate::pairing::Pairing;
use crate::paths::{self, Paths};
use crate::role::Role;
use crate::saved::{self, Saved};
use crate::tailnet::{self, Tailscale};
use crate::web;

/// How the server listens besides its socket.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Options {
    /// Listen on the machine's tailnet addresses on this port.
    pub tailnet: Option<u16>,
    /// Let in anyone Tailscale identifies, not only the machine's owner.
    pub allow_identified: bool,
    /// Serve the phone on this loopback port while this machine is host.
    pub web: Option<u16>,
    /// Serve the phone requests without `Tailscale-User-Login` too.
    pub web_local: bool,
}

impl Options {
    /// Parse options for `run`, `start` and `install`, in any order.
    pub fn parse(args: &[String]) -> Result<Self> {
        let mut options = Self::default();
        let port = |arg: &str, port: &str| {
            let port = port.parse::<u16>().ok().filter(|port| *port > 0);
            port.with_context(|| format!("{arg}: not a port"))
        };
        for arg in args {
            match arg.as_str() {
                "--tailnet" => options.tailnet = Some(pi_rpc::remote::tailnet::DEFAULT_PORT),
                "--tailnet-allow-identified" => options.allow_identified = true,
                "--web" => options.web = Some(web::DEFAULT_PORT),
                "--web-local" => options.web_local = true,
                other => {
                    if let Some(given) = other.strip_prefix("--tailnet=") {
                        options.tailnet = Some(port(other, given)?);
                    } else if let Some(given) = other.strip_prefix("--web=") {
                        options.web = Some(port(other, given)?);
                    } else {
                        bail!("unknown option {other:?}; see gentle-shell-server help");
                    }
                }
            }
        }
        if options.allow_identified && options.tailnet.is_none() {
            bail!("--tailnet-allow-identified needs --tailnet");
        }
        Ok(options)
    }

    /// The arguments that give these options again.
    pub fn args(&self) -> Vec<String> {
        let mut args = Vec::new();
        if let Some(port) = self.tailnet {
            args.push(format!("--tailnet={port}"));
        }
        if self.allow_identified {
            args.push("--tailnet-allow-identified".into());
        }
        if let Some(port) = self.web {
            args.push(format!("--web={port}"));
        }
        if self.web_local {
            args.push("--web-local".into());
        }
        args
    }
}

/// Why phone access is off although it is switched on.
const NOT_HOST: &str = "this machine isn't the host: make it the host to serve phone access";

/// How often phone access switched on, on the host, but not serving (its
/// port taken) is tried again, until it serves, is switched off, the
/// machine steps down or the server stops.
const WEB_RETRY: Duration = Duration::from_secs(30);

/// How many of a session's records may wait for one client. One that falls
/// this far behind is dropped: its connection closes.
const BACKLOG: usize = 256;

/// Bytes a client may have unread before its forwarder waits for it.
const WINDOW: usize = 1024 * 1024;

/// How often a forwarder waiting on its client looks again.
const WAIT_STEP: Duration = Duration::from_millis(20);

/// How long a tailnet listener sleeps with nothing to accept: its stop's wait.
const ACCEPT_PAUSE: Duration = Duration::from_millis(50);

/// How often a tailnet switched on but not listening at start (Tailscale
/// not running yet) is tried again, at first and then after
/// [`TAILNET_RETRY_FAST_FOR`].
const TAILNET_RETRY: Duration = Duration::from_secs(5);
const TAILNET_RETRY_FAST_FOR: Duration = Duration::from_secs(180);
const TAILNET_RETRY_SLOW: Duration = Duration::from_secs(60);

/// How long a client has to say `hello`.
const HELLO_DEADLINE: Duration = Duration::from_secs(10);

/// How long an agent has to exit after it is asked to.
const STOP_GRACE: Duration = Duration::from_secs(5);

const NOT_ATTACHED: &str = "this client is not attached to that session";
const NO_SESSION: &str = "there is no such session";
const NOT_OWNER_EXEC: &str = "only this machine's owner may run commands on it";
const NOT_OWNER_ENGRAM: &str = "only this machine's owner may read its memory";
const NOT_OWNER_FILES: &str = "only this machine's owner may read its files";
const NOT_OWNER_LOGIN: &str = "only this machine's owner may sign in to its providers";

/// How long an agent has to say which conversation file it writes.
const FILE_DEADLINE: Duration = Duration::from_secs(5);

/// Serve at the endpoint in `paths`, and on the tailnet when `options` say
/// so, until a client asks the server to stop.
pub fn serve(paths: &Paths, options: &Options) -> Result<()> {
    paths.create()?;
    // Rewritten each start: the server's program moves when it updates.
    // Agents are told about `gentle-pane` only when this run wrote both,
    // never from a file an older run left.
    let pane_guidance = match write_pane_shim(&paths.dir.join("bin"))
        .context("could not write gentle-pane")
        .and_then(|()| {
            write_pane_guidance(&paths.dir)
                .context("could not write the agents' gentle-pane guidance")
        }) {
        Ok(()) => Some(pane_guidance(&paths.dir)),
        Err(error) => {
            eprintln!("{error:#}; agents won't be told about gentle-pane");
            None
        }
    };
    // With --tailnet it listens there or doesn't start; else as this
    // machine's programs last switched it.
    let mut switch = tailnet::Switch::load(&paths.dir);
    let tailnet = match options.tailnet {
        Some(port) => {
            let bound = listen_on_tailnet(port, options.allow_identified)?;
            // Its port is kept, for when the switch is turned on later.
            if switch.port != port {
                let kept = tailnet::Switch { port, ..switch };
                if let Err(error) = kept.save(&paths.dir) {
                    eprintln!("could not save the tailnet switch: {error:#}");
                }
            }
            switch = tailnet::Switch {
                enabled: true,
                port,
            };
            Some(bound)
        }
        None => None,
    };
    // With --web it serves the phone while host; else as last switched.
    let web_file = paths.dir.join("web.json");
    let mut web_switch = tailnet::Switch::read(&web_file, web::DEFAULT_PORT);
    if let Some(port) = options.web {
        web_switch = tailnet::Switch {
            enabled: true,
            port,
        };
        if let Err(error) = web_switch.write(&web_file) {
            eprintln!("could not save the phone access switch: {error:#}");
        }
    }
    let listener = local::Listener::bind(paths)?;
    eprintln!(
        "gentle-shell-server {} listening at {}",
        crate::VERSION,
        listener.describe()
    );
    // Without them it still serves everything else, and says it has none.
    #[cfg(unix)]
    let terminals = crate::terminal::Terminals::start()
        .inspect_err(|error| eprintln!("serving without terminals: {error}"))
        .ok();
    #[cfg(unix)]
    let has_terminals = terminals.is_some();
    #[cfg(not(unix))]
    let has_terminals = false;
    let server = Arc::new(Server {
        paths: paths.clone(),
        state: Mutex::default(),
        assignment_writes: Mutex::default(),
        counter: AtomicU64::new(0),
        pairing: Mutex::new(Pairing::load(&paths.dir, hello(has_terminals))),
        tailnet: Mutex::new(Tailnet {
            switch,
            allow_identified: options.allow_identified,
            listening: None,
            error: None,
        }),
        role: Mutex::new(Role::load(&paths.dir)),
        instance: saved::new_id(),
        hub: Mutex::default(),
        #[cfg(unix)]
        terminals,
        logins: Arc::default(),
        panes: Mutex::default(),
        pane_wait: wire::pane_wait,
        pane_guidance,
        web: Mutex::new(Web {
            switch: web_switch,
            local: options.web_local,
            running: None,
            error: None,
            retry: None,
        }),
    });
    server.restore();
    // Recover due intake before admitting clients, after the restore so a
    // session it starts is not started again. What it queues starts once,
    // through the owner's start path.
    server.reconcile_activations();
    server.apply_hosting(None);
    // Its own endpoint listens: the hub reaches this machine there.
    server.apply_web(None, None);
    match tailnet {
        Some(bound) => {
            let listening = server.run_tailnet(bound);
            server.tailnet.lock().unwrap().listening = Some(listening);
        }
        None if switch.enabled => {
            server.apply_tailnet(None);
            if server.tailnet.lock().unwrap().listening.is_none() {
                server.retry_tailnet();
            }
        }
        None => {}
    }
    let (activation_stop, activation_wait) = mpsc::channel::<()>();
    let activation_server = server.clone();
    let activation_task = std::thread::Builder::new()
        .name("bot-activations".into())
        .spawn(move || {
            while activation_wait.recv_timeout(Duration::from_secs(60))
                == Err(mpsc::RecvTimeoutError::Timeout)
            {
                activation_server.reconcile_activations();
            }
        })
        .inspect_err(|error| eprintln!("could not start daily bot activation checks: {error}"));
    let token: Option<Arc<str>> = listener.token().map(Arc::from);
    loop {
        let socket = listener.accept();
        if server.stopping() {
            drop(activation_stop);
            if let Ok(task) = activation_task {
                let _ = task.join();
            }
            server.stop();
            break;
        }
        let Ok(socket) = socket else {
            continue;
        };
        let (server, token) = (server.clone(), token.clone());
        let spawned = std::thread::Builder::new()
            .name("client".into())
            .spawn(move || {
                let Ok(connection) = Connection::plain(local::relay_stream(socket), "local".into())
                else {
                    return;
                };
                // Windows: the token first, or nothing.
                if let Some(token) = token {
                    let first = plain::first_message(&connection, HELLO_DEADLINE);
                    if !first.is_some_and(|first| local::presents(&first, &token)) {
                        return;
                    }
                }
                server.admit(connection, Via::Local, None);
            });
        if let Err(error) = spawned {
            eprintln!("could not serve a client: {error}");
        }
    }
    // Dropping the listener removes the endpoint.
    drop(listener);
    eprintln!("stopped");
    Ok(())
}

/// The `hello` the server answers every client with: its version, what it
/// does (`terminals`: whether it has terminals) and the system it runs on.
/// Its pairing host answers paired devices with it as it is (`pairing.rs`);
/// the other clients' adds the machine list's role and this run's id, which
/// a paired device may not read.
pub fn hello(terminals: bool) -> Value {
    let mut hello = plain::hello();
    hello["server"] = json!(crate::VERSION);
    // `close` with `undo` keeps the agent that long (plain::closes_with_undo).
    hello["closeUndo"] = json!(true);
    // It runs `exec` for the machine's owner (plain::runs_exec), reads its
    // Engram (plain::runs_engram) and its files (plain::runs_files) for the
    // same clients, and when it has terminals (Unix) opens them for them
    // too (plain::supports_terminal_sessions).
    hello["exec"] = json!(true);
    hello["engram"] = json!(true);
    hello["files"] = json!(true);
    // It signs in to providers here for the same clients (plain::runs_login).
    hello["login"] = json!(true);
    if terminals {
        hello["terminalSessions"] = json!(true);
    }
    hello["os"] = json!(std::env::consts::OS);
    hello
}

/// Write `gentle-pane` in `bin`, the folder each agent finds first on its
/// PATH: it runs this program's `pane` (`gentle-pane split …`, `list`, …).
fn write_pane_shim(bin: &std::path::Path) -> Result<()> {
    let exe = crate::service::dunce_exe()?;
    std::fs::create_dir_all(bin)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let quoted = exe.to_string_lossy().replace('\'', r"'\''");
        let shim = bin.join("gentle-pane");
        let temp = bin.join(format!(".gentle-pane.{}.tmp", std::process::id()));
        replace_with_temp(&temp, &shim, |temp| {
            std::fs::write(temp, format!("#!/bin/sh\nexec '{quoted}' pane \"$@\"\n"))?;
            std::fs::set_permissions(temp, std::fs::Permissions::from_mode(0o755))
        })?;
    }
    #[cfg(windows)]
    {
        let exe = exe.to_string_lossy().replace('%', "%%");
        let temp = bin.join(format!(".gentle-pane.{}.tmp", std::process::id()));
        replace_with_temp(&temp, &bin.join("gentle-pane.cmd"), |temp| {
            std::fs::write(temp, format!("@echo off\r\n\"{exe}\" pane %*\r\n"))
        })?;
    }
    Ok(())
}

/// Write `temp` with `write` and rename it over `target`, so whoever reads
/// `target` meanwhile reads it whole; `temp` is removed when either fails.
fn replace_with_temp(
    temp: &std::path::Path,
    target: &std::path::Path,
    write: impl FnOnce(&std::path::Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let written = write(temp).and_then(|()| std::fs::rename(temp, target));
    if written.is_err() {
        let _ = std::fs::remove_file(temp);
    }
    written
}

/// The file each agent gets with `--append-system-prompt`: how to use
/// `gentle-pane` ([`crate::pane::GUIDANCE`]). A file, as the app's own:
/// arguments through Windows' `.cmd` launcher mangle quotes and newlines.
fn pane_guidance(dir: &std::path::Path) -> std::path::PathBuf {
    dir.join("pane-instructions.md")
}

fn write_pane_guidance(dir: &std::path::Path) -> Result<()> {
    let temp = dir.join(format!(".pane-instructions.{}.tmp", std::process::id()));
    replace_with_temp(&temp, &pane_guidance(dir), |temp| {
        std::fs::write(temp, crate::pane::GUIDANCE)
    })?;
    Ok(())
}

/// The tailnet listeners bound, with who may come in that way and, when
/// MagicDNS names the machine, its address there.
type Bound = (Tailscale, tailnet::Policy, Vec<TcpListener>, Option<String>);

/// Bind `port` on each of this machine's tailnet addresses, and read who
/// may come in that way and, when MagicDNS names the machine, its address
/// there (`tailscale://<name>:<port>`).
fn listen_on_tailnet(port: u16, allow_identified: bool) -> Result<Bound> {
    let tailscale = Tailscale::find()?;
    let status = tailscale.status()?;
    let policy = tailnet::Policy::new(&status, allow_identified)?;
    let mut listeners = Vec::new();
    for ip in &status.addresses {
        let listener = TcpListener::bind((*ip, port))
            .with_context(|| format!("could not listen on {ip} port {port}"))?;
        eprintln!("listening on the tailnet at {}", listener.local_addr()?);
        // Polled, so a stop needs no caller to wake it.
        listener.set_nonblocking(true)?;
        listeners.push(listener);
    }
    eprintln!("{}", policy.describe());
    let reached = status
        .name
        .as_ref()
        .map(|name| format!("tailscale://{name}:{port}"));
    Ok((tailscale, policy, listeners, reached))
}

struct Server {
    /// Where it listens, to wake the accept loop when it stops.
    paths: Paths,
    state: Mutex<State>,
    /// Serialize assignment and reply writes and consistent reply reads without session state.
    /// It holds the assignments whose launch is in flight: reserved, not yet a session.
    assignment_writes: Mutex<HashSet<String>>,
    /// Numbers clients and attachments; sessions have saved ids.
    counter: AtomicU64,
    /// Its pairing host, for devices that pair with a code.
    pairing: Mutex<Pairing>,
    tailnet: Mutex<Tailnet>,
    /// Whether it keeps the machine list.
    role: Mutex<Role>,
    /// This run of the server, in `hello`: a host tells itself by it.
    instance: String,
    /// While host, its machines kept connected.
    hub: Mutex<Option<Arc<Hub>>>,
    /// Phone access.
    web: Mutex<Web>,
    /// Terminals ([`crate::terminal`]), for whoever may run a program here;
    /// `None` when they couldn't start.
    #[cfg(unix)]
    terminals: Option<crate::terminal::Terminals>,
    /// Sign-in helpers ([`crate::login`]), for the same clients.
    logins: Arc<crate::login::Logins>,
    /// Each `pane_request` waiting for its `pane_result`, by its id: the
    /// client it was sent to, and where its outcome goes.
    panes: Mutex<HashMap<String, PaneWait>>,
    /// How long a `pane_request` asking an op waits for its `pane_result`
    /// ([`wire::pane_wait`]; shorter in tests).
    pane_wait: fn(&PaneOp) -> Duration,
    /// The `gentle-pane` guidance file each agent gets, when this run
    /// wrote both it and the shim.
    pane_guidance: Option<std::path::PathBuf>,
}

/// A `pane_request`'s client number and where its outcome goes.
type PaneWait = (u64, mpsc::Sender<Result<Value, String>>);

/// Phone access: how it is switched, and while it serves, where.
struct Web {
    switch: tailnet::Switch,
    /// `--web-local`.
    local: bool,
    running: Option<web::Running>,
    /// Why it doesn't serve although it is switched on.
    error: Option<String>,
    /// While it is tried again ([`WEB_RETRY`]); dropped to stop that.
    retry: Option<mpsc::Sender<()>>,
}

/// The tailnet listener: how it is switched, and while it listens, where.
struct Tailnet {
    switch: tailnet::Switch,
    /// `--tailnet-allow-identified`.
    allow_identified: bool,
    listening: Option<Listening>,
    /// Why it isn't listening although it is switched on.
    error: Option<String>,
}

/// A tailnet listener running: a thread per address.
struct Listening {
    /// Where the tailnet reaches it, with MagicDNS.
    address: Option<String>,
    /// Tells its threads to stop, which they check between callers.
    stop: Arc<AtomicBool>,
    threads: Vec<std::thread::JoinHandle<()>>,
}

impl Listening {
    /// Stop listening: once this returns, nothing listens on its port.
    fn stop(self) {
        self.stop.store(true, Ordering::SeqCst);
        for thread in self.threads {
            let _ = thread.join();
        }
    }
}

/// How a client came in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Via {
    /// The local endpoint: a program of this account on this machine (the
    /// app, or `stdio` over SSH).
    Local,
    /// The tailnet listener, as whom its policy lets in: the machine's
    /// owner in Tailscale, or not (`--tailnet-allow-identified`).
    Tailnet { owner: bool },
    /// The pairing host, as a paired device.
    Paired,
}

impl Via {
    fn is_owner(self) -> bool {
        matches!(self, Self::Local | Self::Tailnet { owner: true })
    }

    /// Whether it may run a program here (`exec`), open a terminal, read
    /// this machine's Engram or files, or sign in to providers here: this
    /// machine's own programs
    /// (SSH comes in as one), a device the owner paired and confirmed, and
    /// the owner over the tailnet; not someone let in only by
    /// `--tailnet-allow-identified`.
    fn runs_programs(self) -> bool {
        matches!(
            self,
            Self::Local | Self::Paired | Self::Tailnet { owner: true }
        )
    }
}

#[derive(Default)]
struct State {
    sessions: Vec<Session>,
    /// A verified conversation before publication, or a saved bot session
    /// whose agent could not be restored. Keep both in the normal store.
    parked_bots: Vec<(Saved, Option<&'static str>)>,
    clients: Vec<Client>,
    stopping: bool,
}

struct Session {
    id: String,
    title: String,
    cwd: PathBuf,
    process: Arc<PiProcess>,
    /// Bumped each time the agent is replaced (`restart`), so the follower
    /// of an agent that was replaced leaves the session alone.
    generation: u64,
    /// How its agent was started, when a client on this machine chose
    /// (`open` with `launch`): a restart starts it the same way.
    launch: Option<Launch>,
    /// Selects the dedicated launch profile on restart, not session access.
    bot_id: Option<String>,
    /// The dialogs the agent waits on, oldest first.
    questions: Vec<UiRequest>,
    /// A run is going: from `agent_start` to `agent_settled`.
    running: bool,
    /// Subagents and background jobs it started that still run (`agent:` or
    /// `job:` and their id): it works on while they do, its turn over.
    background: std::collections::BTreeSet<String>,
    /// Why the agent stopped on its own, failing. The session stays listed
    /// with it until a client closes it.
    ended: Option<String>,
    /// A client closed it, so its agent's exit is no failure.
    closing: bool,
    /// A client closed it with an undo window: its agent runs on, listed
    /// `closed` and not saved, until the close is undone by an attach or
    /// its window ends ([`Server::close_later`]). Dropping it (an undo, a
    /// newer close, the session gone) ends that close's timer at once.
    closed: Option<mpsc::Sender<()>>,
    /// What the list last said it was doing, and since when (Unix ms).
    activity: Activity,
    since: u64,
    /// Its conversation file, as `get_state` last said: what a restart
    /// resumes.
    session_file: Option<String>,
    /// Brought back after a restart, and no run since.
    restored: bool,
    /// Its title is the name its agent gave it, which a prompt never
    /// replaces.
    named: bool,
    /// What its agent proves it is with when it asks for the panes of the
    /// tab that shows it (`GENTLE_SHELL_PANE_TOKEN`); kept across restarts.
    pane_token: String,
}

impl Session {
    /// Take the name its agent gave it; whether the title changed. An empty
    /// name keeps the title it has.
    fn rename(&mut self, name: &str) -> bool {
        let name = name.trim();
        if name.is_empty() {
            return false;
        }
        self.named = true;
        if self.title == name {
            return false;
        }
        self.title = name.to_string();
        true
    }

    /// What it is doing now: a failure, then a question, then a run or
    /// work it left running in the background.
    fn current(&self) -> Activity {
        if self.ended.is_some() {
            Activity::Error
        } else if !self.questions.is_empty() {
            Activity::Waiting
        } else if self.running || !self.background.is_empty() {
            Activity::Working
        } else {
            Activity::Idle
        }
    }
}

/// What a session in `cwd` is called until something says what it is
/// about: its folder's name.
fn folder_title(cwd: &std::path::Path) -> String {
    cwd.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| cwd.display().to_string())
}

/// A user message's first line of text, as a title: at most
/// [`TITLE_CHARS`] characters, `…` when cut. `None` without text.
fn prompt_title(content: &Value) -> Option<String> {
    let text = match content {
        Value::String(text) => text.as_str(),
        Value::Array(blocks) => blocks
            .iter()
            .find(|block| block["type"] == "text")
            .and_then(|block| block["text"].as_str())?,
        _ => return None,
    };
    let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    let mut title: String = line.chars().take(TITLE_CHARS).collect();
    if line.chars().count() > TITLE_CHARS {
        title.push('…');
    }
    Some(title)
}

/// The longest title a prompt gives a session.
const TITLE_CHARS: usize = 80;

/// Keep `background` up to date with a tool result's or notice's `details`:
/// a Gentle Agents subagent (`gentleAgents`, by `taskId`) or a background
/// job (`gentleJobs`, by `jobId`) runs while its status says so. Whether it
/// changed.
fn note_background(background: &mut std::collections::BTreeSet<String>, details: &Value) -> bool {
    let (key, live) = if let Some(agent) = details.get("gentleAgents") {
        let Some(id) = agent["taskId"].as_str() else {
            return false;
        };
        let status = agent["status"].as_str().unwrap_or_default();
        (
            format!("agent:{id}"),
            matches!(
                status,
                "running" | "queued" | "starting" | "started" | "pending"
            ),
        )
    } else if let Some(job) = details.get("gentleJobs") {
        let Some(id) = job["jobId"].as_str() else {
            return false;
        };
        (format!("job:{id}"), job["status"] == "running")
    } else {
        return false;
    };
    if live {
        background.insert(key)
    } else {
        background.remove(&key)
    }
}

/// An assignment's run as its owner sees it: the stored outcome, whether its
/// session is live now or why it could not be brought back, and, while it
/// is live, its activity as the sessions list reports it.
fn run_summary(state: &State, run: Option<&Run>) -> (Value, Option<Activity>) {
    let session_id = run.and_then(|run| run.session_id.as_deref());
    let (outcome, reason) = run.map_or(("queued", None), |run| run.outcome.status());
    let live = session_id.and_then(|id| {
        state.sessions.iter().find(|session| {
            session.id == id
                && !session.closing
                && session.ended.is_none()
                && !session.process.ended()
        })
    });
    let unavailable = session_id.and_then(|id| {
        state
            .parked_bots
            .iter()
            .find(|(saved, _)| saved.id == id)
            .and_then(|(_, reason)| *reason)
    });
    let mut summary = json!({"state": outcome, "sessionId": session_id,
        "sessionAvailable": live.is_some()});
    if let Some(reason) = reason {
        summary["reason"] = json!(reason);
    }
    if let Some(reason) = unavailable {
        summary["unavailableReason"] = json!(reason);
    }
    (summary, live.map(|session| session.activity))
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

struct Client {
    number: u64,
    connection: Arc<Connection>,
    attached: Vec<Attachment>,
    /// Only one that came in through the local endpoint may choose how an
    /// agent starts; a paired device may not touch the machine list.
    via: Via,
    /// Held by an exec's, an Engram read's or a file read's answer from
    /// waiting for the client to catch up
    /// until it is sent, so answers go one at a time: however many end
    /// together, at most one large answer is queued beyond [`WINDOW`].
    exec_turn: Arc<Mutex<()>>,
}

/// What starting a session's agent takes.
struct Start {
    id: String,
    title: String,
    cwd: PathBuf,
    launch: Option<Launch>,
    bot_id: Option<String>,
    resume: Option<String>,
    restored: bool,
}

struct Attachment {
    session: String,
    number: u64,
    /// The client's id of each request in flight, by the agent's.
    pending: Pending,
    gate: Gate,
    process: Weak<PiProcess>,
    /// Its forwarder's records: closed when it ends, so a forwarder waiting
    /// on a quiet agent stops now and lets go of the client's connection.
    records: async_channel::Receiver<Value>,
    /// The client controls the panes of the tab that shows the session
    /// (`attach` with `panes`).
    panes: bool,
    /// When the client attached, or last sent the session a request or an
    /// answer: the latest gets its agent's `pane_request`.
    used: Instant,
}

impl Drop for Attachment {
    fn drop(&mut self) {
        self.gate.close();
        self.records.close();
    }
}

type Pending = Arc<Mutex<HashMap<String, String>>>;

/// Whether an attachment's forwarder may still send. A send holds it, and
/// it is closed before the client is told it was detached, so nothing the
/// forwarder sends follows that message.
#[derive(Clone, Default)]
struct Gate(Arc<Mutex<bool>>);

impl Gate {
    fn close(&self) {
        *self.0.lock().unwrap() = true;
    }

    fn send(&self, connection: &Connection, message: &Value) -> Result<(), End> {
        let closed = self.0.lock().unwrap();
        if *closed {
            return Err(End::Detached);
        }
        connection.send(message).map_err(|_| End::Behind)
    }
}

/// Why a forwarder stopped.
enum End {
    /// The client fell [`BACKLOG`] records behind, or its connection closed.
    Behind,
    /// The session's agent stopped.
    Stopped,
    /// The attachment is gone: its gate closed.
    Detached,
}

impl State {
    fn client(&mut self, number: u64) -> Option<&mut Client> {
        self.clients
            .iter_mut()
            .find(|client| client.number == number)
    }

    /// Session `id` while generation `generation` of its agent runs.
    fn live(&mut self, id: &str, generation: u64) -> Option<&mut Session> {
        self.session(id)
            .filter(|session| session.generation == generation)
    }

    /// Whether session `id` runs and can be attached to.
    fn available(&self, id: &str) -> bool {
        self.sessions.iter().any(|session| {
            session.id == id
                && !session.closing
                && session.ended.is_none()
                && !session.process.ended()
        })
    }

    fn session(&mut self, id: &str) -> Option<&mut Session> {
        self.sessions.iter_mut().find(|session| session.id == id)
    }

    fn sessions(&self) -> Value {
        let list: Vec<SessionInfo> = self
            .sessions
            .iter()
            .map(|s| SessionInfo {
                id: s.id.clone(),
                title: s.title.clone(),
                cwd: Some(s.cwd.display().to_string()),
                activity: Some(s.activity),
                since: Some(s.since),
                error: s.ended.clone(),
                restored: s.restored,
                closed: s.closed.is_some(),
            })
            .collect();
        wire::sessions(&list)
    }

    /// Bring session `id`'s listed activity up to date; whether it changed,
    /// so the list must be sent again.
    fn refresh(&mut self, id: &str) -> bool {
        let Some(session) = self.session(id) else {
            return false;
        };
        let now = session.current();
        if now == session.activity {
            return false;
        }
        session.activity = now;
        session.since = now_ms();
        true
    }

    /// [`Self::refresh`], then send the list when it changed.
    fn touched(&mut self, id: &str) {
        if self.refresh(id) {
            self.announce();
        }
    }

    /// Send every client the session list, after it changed.
    fn announce(&self) {
        let sessions = self.sessions();
        for client in &self.clients {
            let _ = client.connection.send(&sessions);
        }
    }

    /// Save the sessions to bring back after a restart, at `path`. Not
    /// while stopping: they are taken out then, and must stay saved.
    fn persist(&self, path: &Path) {
        if let Err(error) = self.save(path) {
            eprintln!("could not save the sessions: {error:#}");
        }
    }

    fn save(&self, path: &Path) -> Result<()> {
        if self.stopping {
            return Ok(());
        }
        // One closed and waiting to stop doesn't come back after a restart.
        let list: Vec<Saved> = self
            .sessions
            .iter()
            .filter(|s| s.closed.is_none())
            .map(|s| Saved {
                id: s.id.clone(),
                title: s.title.clone(),
                cwd: s.cwd.display().to_string(),
                session_file: s.session_file.clone(),
                launch: s.launch.clone(),
                bot_id: s.bot_id.clone(),
            })
            .chain(self.parked_bots.iter().map(|(saved, _)| saved.clone()))
            .collect();
        saved::write(path, &list)
    }
}

impl Server {
    fn next(&self) -> u64 {
        self.counter.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// Where the sessions to bring back after a restart are saved.
    fn saved_path(&self) -> PathBuf {
        self.paths.dir.join("sessions.json")
    }

    /// Start again the sessions saved by a previous run, with their ids and
    /// conversations. A failed ordinary restore is dropped as before. A bot
    /// conversation is retained so a later server run can still resume it.
    fn restore(self: &Arc<Self>) {
        let saved = match saved::read(&self.saved_path()) {
            Ok(saved) => saved,
            Err(error) => {
                eprintln!("no sessions restored: {error:#}");
                return;
            }
        };
        // A save by another restoration must not discard a bot entry that
        // has not yet been attempted or that failed this time.
        self.state.lock().unwrap().parked_bots.extend(
            saved
                .iter()
                .filter(|entry| entry.bot_id.is_some())
                .cloned()
                .map(|entry| (entry, None)),
        );
        for entry in saved {
            let cwd = PathBuf::from(&entry.cwd);
            // Ordinary sessions can start afresh. Bot sessions must resume
            // their own conversation.
            let resume = entry
                .session_file
                .filter(|file| entry.bot_id.is_some() || Path::new(file).is_file());
            let started = if entry.bot_id.is_some() && resume.is_none() {
                Err(
                    "the bot conversation file is unavailable; assignment input was not replayed"
                        .into(),
                )
            } else if cwd.is_dir() {
                self.start(Start {
                    id: entry.id.clone(),
                    title: entry.title,
                    cwd,
                    launch: entry.launch,
                    bot_id: entry.bot_id,
                    resume,
                    restored: true,
                })
            } else {
                Err(format!("its folder {} is gone", entry.cwd))
            };
            match started {
                Ok(()) => eprintln!("session {}: restored", entry.id),
                Err(why) => {
                    eprintln!("session {}: not restored: {why}", entry.id);
                    if let Some((_, reason)) = self
                        .state
                        .lock()
                        .unwrap()
                        .parked_bots
                        .iter_mut()
                        .find(|(saved, _)| saved.id == entry.id)
                    {
                        *reason = Some(
                            "could not restore the bot session; its saved conversation was retained",
                        );
                    }
                }
            }
        }
        self.state.lock().unwrap().persist(&self.saved_path());
    }

    /// Ask session `id`'s agent for its conversation file, on a thread of
    /// its own, and save it when it changed.
    fn remember_file_later(self: &Arc<Self>, id: &str) {
        let server = Arc::downgrade(self);
        let id = id.to_string();
        let _ = std::thread::Builder::new()
            .name("session-file".into())
            .spawn(move || {
                if let Some(server) = server.upgrade() {
                    server.remember_file(&id);
                }
            });
    }

    /// [`Self::remember_file_later`], waiting for the answer here.
    fn remember_file(&self, id: &str) {
        let process = {
            let mut state = self.state.lock().unwrap();
            let Some(session) = state.session(id) else {
                return;
            };
            session.process.clone()
        };
        let (file, name) =
            match process.request_blocking(json!({"type": "get_state"}), FILE_DEADLINE) {
                Ok(response) => (
                    response.data["sessionFile"].as_str().map(str::to_string),
                    response.data["sessionName"].as_str().map(str::to_string),
                ),
                Err(error) => {
                    eprintln!("session {id}: could not read its conversation file: {error:#}");
                    return;
                }
            };
        let mut state = self.state.lock().unwrap();
        let Some(session) = state.session(id) else {
            return;
        };
        let renamed = name.is_some_and(|name| session.rename(&name));
        if file.is_some() && session.session_file != file {
            session.session_file = file;
        } else if !renamed {
            return;
        }
        state.persist(&self.saved_path());
        if renamed {
            state.announce();
        }
    }

    fn stopping(&self) -> bool {
        self.state.lock().unwrap().stopping
    }

    /// Listen on the tailnet listeners `bound`, a thread each.
    fn run_tailnet(self: &Arc<Self>, bound: Bound) -> Listening {
        let (tailscale, policy, listeners, address) = bound;
        let tailscale = Arc::new(tailscale);
        let stop = Arc::new(AtomicBool::new(false));
        let mut threads = Vec::new();
        for listener in listeners {
            let (server, tailscale, stop) = (self.clone(), tailscale.clone(), stop.clone());
            match std::thread::Builder::new()
                .name("tailnet".into())
                .spawn(move || server.serve_tailnet(&listener, &tailscale, policy, &stop))
            {
                Ok(thread) => threads.push(thread),
                Err(error) => eprintln!("could not listen on the tailnet: {error}"),
            }
        }
        Listening {
            address,
            stop,
            threads,
        }
    }

    /// Switched on but not listening at start: try again in the background,
    /// every [`TAILNET_RETRY`] and after [`TAILNET_RETRY_FAST_FOR`] every
    /// [`TAILNET_RETRY_SLOW`], until it listens, the switch is turned off or
    /// the server stops. Each try tells this machine's clients how it stands.
    fn retry_tailnet(self: &Arc<Self>) {
        let server = Arc::downgrade(self);
        let spawned = std::thread::Builder::new()
            .name("tailnet-retry".into())
            .spawn(move || {
                let started = Instant::now();
                loop {
                    std::thread::sleep(if started.elapsed() < TAILNET_RETRY_FAST_FOR {
                        TAILNET_RETRY
                    } else {
                        TAILNET_RETRY_SLOW
                    });
                    let Some(server) = server.upgrade() else {
                        return;
                    };
                    let waiting = {
                        let tailnet = server.tailnet.lock().unwrap();
                        tailnet.switch.enabled && tailnet.listening.is_none()
                    };
                    if !waiting || server.stopping() {
                        return;
                    }
                    server.apply_tailnet(None);
                }
            });
        if let Err(error) = spawned {
            eprintln!("could not try the tailnet again: {error}");
        }
    }

    /// Listen on the tailnet as `enabled` switches it (saved), or as it is
    /// switched; how it stands then. Switched off, the listener stops and
    /// whoever came in that way is let go. Every local client is told.
    fn apply_tailnet(self: &Arc<Self>, enabled: Option<bool>) -> wire::Hosting {
        let (on, stopped) = {
            let mut tailnet = self.tailnet.lock().unwrap();
            if let Some(enabled) = enabled {
                tailnet.switch.enabled = enabled;
                if let Err(error) = tailnet.switch.save(&self.paths.dir) {
                    eprintln!("could not save the tailnet switch: {error:#}");
                }
            }
            let mut stopped = None;
            if !tailnet.switch.enabled {
                tailnet.error = None;
                stopped = tailnet.listening.take();
            } else if tailnet.listening.is_none() {
                match listen_on_tailnet(tailnet.switch.port, tailnet.allow_identified) {
                    Ok(bound) => {
                        tailnet.error = None;
                        tailnet.listening = Some(self.run_tailnet(bound));
                    }
                    Err(error) => {
                        eprintln!("could not listen on the tailnet: {error:#}");
                        tailnet.error = Some(format!("{error:#}"));
                    }
                }
            }
            (tailnet.switch.enabled, stopped)
        };
        // Out of the lock: how it stands is read meanwhile.
        if let Some(listening) = stopped {
            listening.stop();
            eprintln!("stopped listening on the tailnet");
        }
        if !on {
            for client in &self.state.lock().unwrap().clients {
                if matches!(client.via, Via::Tailnet { .. }) {
                    client.connection.finish();
                }
            }
        }
        let status = self.hosting();
        self.tell_local(&self.hosting_message());
        status
    }

    /// Take tailnet callers on `listener`: each is served once the
    /// machine's Tailscale names it and `policy` lets it in, and refused
    /// with why otherwise. Ends within a pause of `stop`.
    fn serve_tailnet(
        self: Arc<Self>,
        listener: &TcpListener,
        tailscale: &Arc<Tailscale>,
        policy: tailnet::Policy,
        stop: &AtomicBool,
    ) {
        while !stop.load(Ordering::SeqCst) {
            let Ok((socket, _)) = listener.accept() else {
                std::thread::sleep(ACCEPT_PAUSE);
                continue;
            };
            // Accepted sockets may inherit the listener's non-blocking mode.
            if socket.set_nonblocking(false).is_err() {
                continue;
            }
            let (server, tailscale) = (self.clone(), tailscale.clone());
            let _ = std::thread::Builder::new()
                .name("tailnet-client".into())
                .spawn(move || {
                    let Ok(peer) = socket.peer_addr() else {
                        return;
                    };
                    let caller = tailscale.whois(peer);
                    let refusal = match &caller {
                        Ok(caller) => policy.admits(caller).err(),
                        Err(error) => {
                            Some(format!("Tailscale could not say who {peer} is: {error:#}"))
                        }
                    };
                    let owner = caller.as_ref().is_ok_and(|caller| policy.is_owner(caller));
                    let label = match &caller {
                        Ok(caller) => format!("{} on {}", caller.login, caller.node),
                        Err(_) => peer.to_string(),
                    };
                    eprintln!(
                        "tailnet: {label} {}",
                        refusal
                            .as_deref()
                            .map_or("connected".into(), |why| format!("refused: {why}"))
                    );
                    if let Ok(connection) = Connection::plain(Stream::Tcp(socket), label) {
                        server.admit(connection, Via::Tailnet { owner }, refusal);
                    }
                });
        }
    }

    /// Serve `connection` until it closes: `hello`, then its messages in
    /// order. With a `refusal`, it is told why after its `hello`, and closed.
    fn admit(self: Arc<Self>, connection: Connection, via: Via, refusal: Option<String>) {
        let hello = plain::first_message(&connection, HELLO_DEADLINE);
        if hello
            .as_ref()
            .is_none_or(|hello| plain::check_hello(hello).is_err())
        {
            let _ = connection.send(&wire::refused("a client starts with hello in version 1"));
            connection.finish();
            return;
        }
        if let Some(refusal) = refusal {
            let _ = connection.send(&wire::refused(&refusal));
            connection.finish();
            return;
        }
        #[cfg(unix)]
        let mut hello = self::hello(self.terminals.is_some());
        #[cfg(not(unix))]
        let mut hello = self::hello(false);
        let role = wire::machine_list(self.role.lock().unwrap().list());
        hello["host"] = role["host"].clone();
        hello["hostMoved"] = role["hostMoved"].clone();
        hello["instance"] = json!(self.instance);
        if via.is_owner() {
            hello["botDefinitions"] = json!(true);
            hello["botAssignments"] = json!(true);
            hello["botAssignmentReplies"] = json!(true);
            hello["botAssignmentRuns"] = json!(true);
            hello["botActivations"] = json!(true);
            hello["botDelete"] = json!(true);
        }
        if connection.send(&hello).is_err() {
            return;
        }
        self.serve_client(connection, via);
    }

    /// Serve `connection`, past `hello`, until it closes: its messages in
    /// order.
    fn serve_client(self: Arc<Self>, connection: Connection, via: Via) {
        let local = via == Via::Local;
        let messages = connection.incoming();
        let number = self.next();
        self.state.lock().unwrap().clients.push(Client {
            number,
            connection: Arc::new(connection),
            attached: Vec::new(),
            via,
            exec_turn: Arc::default(),
        });
        while let Ok(message) = messages.recv_blocking() {
            // Only this machine's own programs stop the server.
            if message["type"] == "stop_server" && local {
                self.state.lock().unwrap().stopping = true;
                // The accept loop is blocked: one more connection wakes it,
                // and it stops the server.
                let _ = local::connect(&self.paths);
                break;
            }
            if !self.handle(number, &message) {
                break;
            }
        }
        #[cfg(unix)]
        if let Some(terminals) = &self.terminals {
            terminals.detach(number);
        }
        // Its sign-in helpers stop with it.
        self.logins.detach(number);
        self.state
            .lock()
            .unwrap()
            .clients
            .retain(|client| client.number != number);
        // Its pane requests end: whoever waits on them hears it left.
        self.panes
            .lock()
            .unwrap()
            .retain(|_, (asked, _)| *asked != number);
    }

    /// Listen for paired devices as `setting` says (saved), or as the saved
    /// setting does; how the pairing host stands then. Every local client
    /// is told.
    fn apply_hosting(self: &Arc<Self>, setting: Option<wire::HostSetting>) -> wire::Hosting {
        let incoming = self.pairing.lock().unwrap().apply(setting);
        let status = self.hosting();
        if let Some((incoming, requests)) = incoming {
            let server = Arc::downgrade(self);
            let _ = std::thread::Builder::new()
                .name("pairing-requests".into())
                .spawn(move || {
                    // A device asks to pair, or its request ends: this
                    // machine's clients show it, or stop.
                    while requests.recv_blocking().is_ok() {
                        let Some(server) = server.upgrade() else {
                            return;
                        };
                        server.tell_local(&server.hosting_message());
                    }
                });
            let server = Arc::downgrade(self);
            let _ = std::thread::Builder::new()
                .name("paired".into())
                .spawn(move || {
                    // Ends when the listener goes (a new setting, or off).
                    while let Ok(connection) = incoming.recv_blocking() {
                        let Some(server) = server.upgrade() else {
                            return;
                        };
                        // A device that just paired is in the list now.
                        server.announce_devices();
                        let _ = std::thread::Builder::new()
                            .name("device".into())
                            .spawn(move || server.serve_client(connection, Via::Paired));
                    }
                });
        }
        self.tell_local(&self.hosting_message());
        status
    }

    /// `hosting`, with how phone access stands (`web`).
    fn hosting_message(&self) -> Value {
        let mut message = wire::hosting(&self.hosting());
        let web = self.web.lock().unwrap();
        message["web"] = wire::WebStatus {
            on: web.switch.enabled,
            port: web.switch.port,
            error: web.error.clone(),
            prefix: web
                .running
                .as_ref()
                .map(|running| running.prefix.clone())
                .unwrap_or_default(),
        }
        .to_json();
        message
    }

    /// Keep the hub as the role and phone access (`on`) say: while host with
    /// phone access on, it follows the machine list; otherwise it doesn't run,
    /// so no machine is connected (and its server started again) for a phone
    /// that can't come. The hub, while it runs.
    fn apply_role(&self, on: bool) -> Option<Arc<Hub>> {
        let list = self.role.lock().unwrap().list().clone();
        let stale = {
            let mut hub = self.hub.lock().unwrap();
            match hub.as_ref() {
                Some(hub) if list.host && on => {
                    hub.set_machines(&list.machines);
                    None
                }
                None if list.host && on => {
                    let started =
                        Hub::start(self.paths.clone(), self.instance.clone(), &list.machines);
                    *hub = Some(started);
                    None
                }
                _ => hub.take(),
            }
        };
        if let Some(hub) = stale {
            hub.stop();
        }
        self.hub.lock().unwrap().clone()
    }

    /// Serve the phone as `enabled` and `port` switch it (saved), or as it
    /// is switched, while this machine is the host. Its hub runs only while
    /// it serves; failing to (its port taken), it is tried again every
    /// [`WEB_RETRY`]. Every local client is told how it stands.
    fn apply_web(self: &Arc<Self>, enabled: Option<bool>, port: Option<u16>) {
        let stopped = {
            let mut web = self.web.lock().unwrap();
            let before = web.switch;
            if let Some(enabled) = enabled {
                web.switch.enabled = enabled;
            }
            if let Some(port) = port {
                web.switch.port = port;
            }
            if web.switch != before
                && let Err(error) = web.switch.write(&self.paths.dir.join("web.json"))
            {
                eprintln!("could not save the phone access switch: {error:#}");
            }
            let (port, local) = (web.switch.port, web.local);
            let host = self.role.lock().unwrap().list().host;
            if !(web.switch.enabled && host) {
                self.apply_role(false);
                web.retry = None;
                web.error = web.switch.enabled.then(|| NOT_HOST.to_string());
                web.running.take()
            } else if web
                .running
                .as_ref()
                .is_some_and(|running| running.port == port)
            {
                self.apply_role(true);
                None
            } else {
                let stale = web.running.take();
                // The port first: the hub starts only once it is taken.
                let started = web::bind(port, &self.paths.dir).and_then(|bound| {
                    let hub = self
                        .apply_role(true)
                        .ok_or_else(|| anyhow::anyhow!(NOT_HOST))?;
                    bound.serve(hub, local)
                });
                match started {
                    Ok(running) => {
                        web.running = Some(running);
                        web.error = None;
                        web.retry = None;
                    }
                    Err(error) => {
                        eprintln!("phone access: {error:#}");
                        self.apply_role(false);
                        web.error = Some(format!("{error:#}"));
                        if web.retry.is_none() {
                            web.retry = self.retry_web();
                        }
                    }
                }
                stale
            }
        };
        // Out of the lock: how it stands is read meanwhile.
        if let Some(stopped) = stopped {
            stopped.stop();
            eprintln!("phone access: stopped");
        }
        self.tell_local(&self.hosting_message());
    }

    /// Try phone access again every [`WEB_RETRY`] until the sender returned
    /// is dropped (it serves, is switched off, or this machine steps down)
    /// or the server stops.
    fn retry_web(self: &Arc<Self>) -> Option<mpsc::Sender<()>> {
        let (cancel, cancelled) = mpsc::channel::<()>();
        let server = Arc::downgrade(self);
        let spawned = std::thread::Builder::new()
            .name("web-retry".into())
            .spawn(move || {
                while let Err(mpsc::RecvTimeoutError::Timeout) = cancelled.recv_timeout(WEB_RETRY) {
                    let Some(server) = server.upgrade() else {
                        return;
                    };
                    if server.stopping() {
                        return;
                    }
                    server.apply_web(None, None);
                }
            });
        match spawned {
            Ok(_) => Some(cancel),
            Err(error) => {
                eprintln!("could not try phone access again: {error}");
                None
            }
        }
    }

    /// How its pairing host stands, and its tailnet listener.
    fn hosting(&self) -> wire::Hosting {
        let tailnet = self.tailnet.lock().unwrap();
        wire::Hosting {
            tailnet: tailnet.switch.enabled.then(|| wire::TailnetStatus {
                address: tailnet
                    .listening
                    .as_ref()
                    .and_then(|listening| listening.address.clone()),
                error: tailnet.error.clone(),
            }),
            ..self.pairing.lock().unwrap().status()
        }
    }

    /// Send `message` to every client on this machine.
    fn tell_local(&self, message: &Value) {
        self.tell(message, |via| via == Via::Local);
    }

    /// Send `message` to every client that came in a way `to` takes.
    fn tell(&self, message: &Value, to: impl Fn(Via) -> bool) {
        for client in &self.state.lock().unwrap().clients {
            if to(client.via) {
                let _ = client.connection.send(message);
            }
        }
    }

    /// Change the machine list with `change`; every client but paired
    /// devices hears the list that follows, and the hub follows it.
    fn change_role(
        self: &Arc<Self>,
        change: impl FnOnce(&mut Role) -> Result<(), String>,
    ) -> Result<Option<Value>, String> {
        let list = {
            let mut role = self.role.lock().unwrap();
            change(&mut role)?;
            wire::machine_list(role.list())
        };
        self.tell(&list, |via| via != Via::Paired);
        self.apply_web(None, None);
        Ok(None)
    }

    /// The paired devices, to every client on this machine.
    fn announce_devices(&self) {
        let devices = self.pairing.lock().unwrap().devices();
        match devices {
            Ok(devices) => self.tell_local(&wire::devices(&devices)),
            Err(error) => eprintln!("could not read the paired devices: {error}"),
        }
    }

    /// Stop every session, once the server is stopping: clients are told,
    /// and the agents asked to exit. The sessions stay saved, with their
    /// latest conversation files, for the next run. The accept loop runs it
    /// before `serve` returns, so the process outlives it: `stop` (the
    /// command) wakes that loop again each time it checks whether the server
    /// is gone.
    fn stop(&self) {
        #[cfg(unix)]
        if let Some(terminals) = &self.terminals {
            terminals.stop();
        }
        // Before the local endpoint closes and `stop` (the command) returns,
        // so a server started next can listen on the same port.
        self.pairing.lock().unwrap().close();
        let serving = {
            let mut web = self.web.lock().unwrap();
            web.retry = None;
            web.running.take()
        };
        if let Some(serving) = serving {
            serving.stop();
        }
        let hub = self.hub.lock().unwrap().take();
        if let Some(hub) = hub {
            hub.stop();
        }
        let ids: Vec<String> = {
            let state = self.state.lock().unwrap();
            state.sessions.iter().map(|s| s.id.clone()).collect()
        };
        for id in &ids {
            self.remember_file(id);
        }
        let (sessions, clients) = {
            let mut state = self.state.lock().unwrap();
            (
                std::mem::take(&mut state.sessions),
                std::mem::take(&mut state.clients),
            )
        };
        for client in &clients {
            for attachment in &client.attached {
                attachment.gate.close();
                let _ = client
                    .connection
                    .send(&wire::detached(&attachment.session, "the server stopped"));
            }
            client.connection.finish();
        }
        for session in &sessions {
            session.process.shutdown(STOP_GRACE);
        }
        // Wait for them, so a service manager stopping the server next
        // finds nothing left to kill.
        for session in &sessions {
            for _ in 0..(STOP_GRACE.as_millis() / 50 + 20) {
                if session.process.ended() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        // `finish` only queues what the clients were told: it goes out on
        // each connection's writer thread, which ends with this process.
        let until = Instant::now() + STOP_GRACE;
        for client in &clients {
            while client.connection.unsent() > 0 && Instant::now() < until {
                std::thread::sleep(WAIT_STEP);
            }
        }
    }

    /// A failed checkpoint/history must not stop other bots or the session relay.
    fn reconcile_activations(self: &Arc<Self>) {
        let bots = match crate::bots::list(&self.paths.bots()) {
            Ok(bots) => bots,
            Err(error) => {
                eprintln!("could not check daily bot activations: {error}");
                return;
            }
        };
        let clock = activations::Clock::now();
        let mut queued = Vec::new();
        for bot in bots {
            if self.stopping() {
                break;
            }
            let launching = self.assignment_writes.lock().unwrap();
            let running = self.running_assignment(&launching);
            if let Err(error) =
                activations::reconcile(&self.paths, &bot.id, clock, &mut queued, &running)
            {
                eprintln!(
                    "could not reconcile daily activation for bot {}: {error}",
                    bot.id
                );
            }
        }
        for assignment in queued {
            if self.stopping() {
                break;
            }
            self.start_activated(&assignment.bot_id, &assignment.id);
        }
    }

    /// Whether a bot assignment must stay in its history: its launch is in
    /// flight or its session runs. Called under the assignment lock.
    fn running_assignment<'a>(
        &'a self,
        launching: &'a HashSet<String>,
    ) -> impl Fn(&str, Option<&str>) -> bool + 'a {
        move |assignment, session| {
            launching.contains(assignment)
                || session.is_some_and(|id| self.state.lock().unwrap().available(id))
        }
    }

    /// Start activated work as its owner's `bot_assignment_start` would, once:
    /// work that already has a run (started, or refused with its reason) is
    /// left as it is, so a failure is never retried on its own.
    fn start_activated(self: &Arc<Self>, bot_id: &str, assignment_id: &str) {
        let history = self.paths.bot_assignments(bot_id);
        let untried = {
            let _write = self.assignment_writes.lock().unwrap();
            assignments::run(&history, assignment_id).map(|run| run.is_none())
        };
        if untried == Ok(true)
            && let Err(error) = self.assignment_run(bot_id, assignment_id, true)
        {
            eprintln!("bot {bot_id}: assignment {assignment_id} was not started: {error}");
        }
    }

    /// Act on one message from client `number` and answer it: an error, and
    /// nothing changed, when it is malformed or can't be done. `false` once
    /// the client is gone.
    fn handle(self: &Arc<Self>, number: u64, message: &Value) -> bool {
        if self.state.lock().unwrap().client(number).is_none() {
            return false;
        }
        let reply = match DeviceMessage::parse(message) {
            Ok(parsed) => self.act(number, parsed),
            Err(reason) => {
                self.unreadable_pane_result(number, message);
                Err(reason)
            }
        };
        let reply = match reply {
            Ok(None) => return true,
            Ok(Some(reply)) => reply,
            Err(reason) => wire::error(message, &reason),
        };
        if let Some(client) = self.state.lock().unwrap().client(number) {
            let _ = client.connection.send(&reply);
        }
        true
    }

    /// When `message`, which didn't parse, is a `pane_result` for a request
    /// asked of client `number`, end that request now with why, rather than
    /// leave the command waiting out the op's whole wait.
    fn unreadable_pane_result(&self, number: u64, message: &Value) {
        if message["type"] != "pane_result" {
            return;
        }
        let Some(id) = message["id"].as_str() else {
            return;
        };
        let mut panes = self.panes.lock().unwrap();
        if !panes.get(id).is_some_and(|(asked, _)| *asked == number) {
            return;
        }
        if let Some((_, wait)) = panes.remove(id) {
            let _ = wait.send(Err(
                "the app sent an answer this server can't read (update Gentle Shell Desktop)"
                    .into(),
            ));
        }
    }

    fn act(self: &Arc<Self>, number: u64, message: DeviceMessage) -> Result<Option<Value>, String> {
        // How an agent starts is for this machine's own programs to choose.
        let via = || {
            let mut state = self.state.lock().unwrap();
            state.client(number).map(|client| client.via)
        };
        let local = || via() == Some(Via::Local);
        // The machine list is the owner's: read by any client but a
        // paired device, changed only by this machine's programs or its
        // owner over the tailnet.
        let unpaired = |what: &str| {
            if via() == Some(Via::Paired) {
                Err(format!("a paired device may not {what}"))
            } else {
                Ok(())
            }
        };
        let owner = |what: &str| {
            unpaired(what)?;
            if via().is_some_and(Via::is_owner) {
                Ok(())
            } else {
                Err(format!("only this machine's owner may {what}"))
            }
        };
        let choose = |launch: &Option<Launch>, resume: &Option<String>| {
            if (launch.is_some() || resume.is_some()) && !local() {
                Err("only a client on this machine may choose how an agent starts".to_string())
            } else {
                Ok(())
            }
        };
        let only_here = |what: &str| {
            if local() {
                Ok(())
            } else {
                Err(format!("only a client on this machine may {what}"))
            }
        };
        match message {
            DeviceMessage::List => Ok(Some(self.state.lock().unwrap().sessions())),
            DeviceMessage::BotCreate { id, mut bot } => {
                owner("create a private bot")?;
                let cwd = folder(&bot.cwd)
                    .map_err(|_| "cwd must name an existing folder on this machine")?;
                bot.cwd = wire::bot_workspace(cwd.to_str().unwrap_or_default())?;
                let created = {
                    // Hold the server state lock across read and atomic save
                    // so two clients can't each overwrite the other's create.
                    let _state = self.state.lock().unwrap();
                    crate::bots::create(&self.paths.bots(), bot)?
                };
                Ok(Some(wire::bot_created(&id, &created)))
            }
            DeviceMessage::BotList { id } => {
                owner("list private bots")?;
                let bots = {
                    let _state = self.state.lock().unwrap();
                    crate::bots::list(&self.paths.bots())?
                };
                Ok(Some(wire::bots(&id, &bots)))
            }
            DeviceMessage::BotDelete { id, bot_id } => {
                owner("delete a private bot")?;
                // The assignment lock first, as every other writer takes it:
                // no launch can begin while the checks and the removal run.
                let launching = self.assignment_writes.lock().unwrap();
                assignments::check_deletable(&self.paths, &bot_id, &launching)?;
                // The definition goes first, in one atomic save: from then on
                // the bot is gone for every request, and a crash leaves only
                // files no request can reach, never a bot missing its records.
                {
                    let _state = self.state.lock().unwrap();
                    crate::bots::remove(&self.paths.bots(), &bot_id)?;
                }
                // Best effort: an orphan left by a failure here is never read,
                // but it is logged. Sessions and their conversations are not
                // the bot's to remove.
                match self.paths.bot_files(&bot_id) {
                    Ok(files) => {
                        for file in files {
                            if let Err(error) = std::fs::remove_file(&file) {
                                eprintln!(
                                    "could not remove {} of deleted private bot {bot_id}: {error}",
                                    file.display()
                                );
                            }
                        }
                    }
                    Err(error) => eprintln!(
                        "could not list the state folder to clean up deleted private bot {bot_id}: {error:#}"
                    ),
                }
                Ok(Some(wire::bot_deleted(&id, &bot_id)))
            }
            DeviceMessage::BotActivationDailySet { id, bot_id, daily } => {
                owner("configure private bot activations")?;
                let _write = self.assignment_writes.lock().unwrap();
                activations::configure(
                    &self.paths,
                    &bot_id,
                    daily.as_ref(),
                    activations::Clock::now(),
                )?;
                Ok(Some(
                    json!({"type":"bot_activation_daily", "id":id, "botId":bot_id, "daily":daily}),
                ))
            }
            DeviceMessage::BotActivationDailyGet { id, bot_id } => {
                owner("read private bot activations")?;
                let daily = {
                    let _write = self.assignment_writes.lock().unwrap();
                    activations::current(&self.paths, &bot_id)?
                };
                // The machine's clock, so the owner reads the rule's times on it.
                Ok(Some(
                    json!({"type":"bot_activation_daily", "id":id, "botId":bot_id, "daily":daily,
                        "clock":activations::Clock::now().wire()}),
                ))
            }
            DeviceMessage::BotActivationEvent {
                id,
                bot_id,
                work_key,
                occurrence_id,
                text,
            } => {
                owner("admit a private bot activation event")?;
                let assignment = {
                    let launching = self.assignment_writes.lock().unwrap();
                    activations::admit_event(
                        &self.paths,
                        &bot_id,
                        &work_key,
                        &occurrence_id,
                        text,
                        &self.running_assignment(&launching),
                    )?
                };
                self.start_activated(&bot_id, &assignment.id);
                Ok(Some(
                    json!({"type":"bot_activation_queued", "id":id, "assignment":assignment}),
                ))
            }
            DeviceMessage::BotAssignmentSubmit {
                id,
                bot_id,
                submission_id,
                text,
            } => {
                owner("submit a private bot assignment")?;
                let path = crate::assignments::history_path(&self.paths, &bot_id)?;
                let assignment = {
                    let launching = self.assignment_writes.lock().unwrap();
                    crate::assignments::submit(
                        &path,
                        bot_id,
                        submission_id,
                        text,
                        &self.running_assignment(&launching),
                    )?
                };
                Ok(Some(wire::bot_assignment_submitted(&id, &assignment)))
            }
            DeviceMessage::BotAssignmentList { id, bot_id } => {
                owner("list private bot assignments")?;
                let path = crate::assignments::history_path(&self.paths, &bot_id)?;
                let assignments = crate::assignments::list(&path, &bot_id)?;
                // Only read: a run that can't be read is left out, not the list.
                let runs: Vec<_> = {
                    let _read = self.assignment_writes.lock().unwrap();
                    assignments
                        .iter()
                        .filter_map(|record| {
                            Some((&record.id, assignments::run(&path, &record.id).ok()?))
                        })
                        .collect()
                };
                let state = self.state.lock().unwrap();
                let runs: serde_json::Map<_, _> = runs
                    .into_iter()
                    .map(|(id, run)| {
                        let (mut summary, activity) = run_summary(&state, run.as_ref());
                        if let Some(activity) = activity {
                            summary["activity"] = json!(activity.as_str());
                        }
                        (id.clone(), summary)
                    })
                    .collect();
                let mut reply = wire::bot_assignments(&id, &bot_id, &assignments);
                reply["runs"] = runs.into();
                Ok(Some(reply))
            }
            DeviceMessage::BotAssignmentRun {
                id,
                bot_id,
                assignment_id,
                start,
            } => {
                owner(if start {
                    "start a private bot assignment"
                } else {
                    "read a private bot assignment run"
                })?;
                let run = self.assignment_run(&bot_id, &assignment_id, start)?;
                let (mut reply, _) = run_summary(&self.state.lock().unwrap(), run.as_ref());
                reply["type"] = json!("bot_assignment_run");
                reply["id"] = json!(id);
                reply["botId"] = json!(bot_id);
                reply["assignmentId"] = json!(assignment_id);
                Ok(Some(reply))
            }
            DeviceMessage::BotAssignmentReplyAppend { id, reply } => {
                owner("append a private bot assignment reply")?;
                let path = crate::assignments::history_path(&self.paths, &reply.bot_id)?;
                let reply = {
                    let _write = self.assignment_writes.lock().unwrap();
                    crate::assignments::append_reply(&path, reply)?
                };
                Ok(Some(wire::bot_assignment_reply_appended(&id, &reply)))
            }
            DeviceMessage::BotAssignmentReplyList {
                id,
                bot_id,
                assignment_id,
            } => {
                owner("list private bot assignment replies")?;
                let path = crate::assignments::history_path(&self.paths, &bot_id)?;
                let replies = {
                    let _read = self.assignment_writes.lock().unwrap();
                    crate::assignments::list_replies(&path, &bot_id, &assignment_id)?
                };
                Ok(Some(wire::bot_assignment_replies(
                    &id,
                    &bot_id,
                    &assignment_id,
                    &replies,
                )))
            }
            DeviceMessage::TerminalList { .. }
            | DeviceMessage::TerminalOpen { .. }
            | DeviceMessage::TerminalAttach { .. }
            | DeviceMessage::TerminalInput { .. }
            | DeviceMessage::TerminalResize { .. }
            | DeviceMessage::TerminalClose { .. } => {
                // A shell runs programs: whoever may `exec`, refused alike.
                if !via().is_some_and(Via::runs_programs) {
                    return Err(NOT_OWNER_EXEC.into());
                }
                #[cfg(unix)]
                if let Some(terminals) = &self.terminals {
                    let connection = self
                        .state
                        .lock()
                        .unwrap()
                        .client(number)
                        .map(|client| client.connection.clone())
                        .ok_or("terminal connection is closed")?;
                    return terminals.act(number, &connection, message);
                }
                Err("terminal sessions are unavailable".into())
            }
            DeviceMessage::Host { setting } => {
                only_here("change how devices pair")?;
                if let Some(setting) = setting {
                    self.apply_hosting(Some(setting));
                }
                Ok(Some(self.hosting_message()))
            }
            DeviceMessage::Pair { id, reach } => {
                only_here("change how devices pair")?;
                let link = self.pairing.lock().unwrap().pair(&reach)?;
                Ok(Some(wire::pairing(&id, &link)))
            }
            DeviceMessage::Devices => {
                only_here("change how devices pair")?;
                let devices = self.pairing.lock().unwrap().devices()?;
                Ok(Some(wire::devices(&devices)))
            }
            DeviceMessage::Revoke { key } => {
                only_here("change how devices pair")?;
                self.pairing.lock().unwrap().revoke(&key)?;
                self.announce_devices();
                Ok(None)
            }
            // Every local client hears the `hosting` that follows.
            DeviceMessage::Decide { key, confirmed } => {
                only_here("change how devices pair")?;
                self.pairing.lock().unwrap().decide(&key, confirmed)?;
                Ok(None)
            }
            DeviceMessage::Open {
                id,
                cwd,
                launch,
                resume,
            } => {
                choose(&launch, &resume)?;
                let session = self.open(&cwd, launch, resume)?;
                Ok(Some(wire::opened(&id, &session)))
            }
            DeviceMessage::Restart {
                session,
                cwd,
                launch,
                resume,
            } => {
                choose(&launch, &resume)?;
                self.restart(&session, &cwd, launch, resume).map(|()| None)
            }
            DeviceMessage::Browse { id, path } => {
                let (path, entries) = browse(&path)?;
                Ok(Some(wire::folder(&id, &path, &entries)))
            }
            DeviceMessage::Close { session, undo } => {
                let mut state = self.state.lock().unwrap();
                // Another client still follows it: a close it could undo
                // only lets go of this client, as a detach.
                let followed = state.clients.iter().any(|client| {
                    client.number != number && client.attached.iter().any(|a| a.session == session)
                });
                let found = state.session(&session).ok_or(NO_SESSION)?;
                if found.ended.is_some() {
                    // Its agent is gone already: closing only unlists it.
                    state.sessions.retain(|s| s.id != session);
                    state.persist(&self.saved_path());
                    state.announce();
                } else if undo.is_some() && followed {
                    drop(state);
                    return Ok(self.detach(number, &session).unwrap_or(None));
                } else if let Some(secs) = undo {
                    // A newer close replaces the timer of an older one.
                    let (pending, cancelled) = mpsc::channel();
                    found.closed = Some(pending);
                    state.persist(&self.saved_path());
                    state.announce();
                    drop(state);
                    eprintln!("session {session}: closed, undoable for {secs} s");
                    self.close_later(&session, cancelled, Duration::from_secs(secs));
                } else {
                    found.closing = true;
                    found.process.shutdown(STOP_GRACE);
                }
                Ok(None)
            }
            DeviceMessage::Attach { session, panes } => {
                self.attach(number, session, panes).map(|()| None)
            }
            // Only the session's agent has its token, and runs here.
            DeviceMessage::Pane {
                id,
                session,
                token,
                op,
            } => {
                only_here("control a session's panes")?;
                self.pane(number, id, &session, &token, op).map(|()| None)
            }
            DeviceMessage::PaneResult { id, outcome } => {
                // Answered only by the client it was sent to.
                let mut panes = self.panes.lock().unwrap();
                if !panes.get(&id).is_some_and(|(asked, _)| *asked == number) {
                    return Err("there is no such pane request".into());
                }
                if let Some((_, wait)) = panes.remove(&id) {
                    let _ = wait.send(outcome);
                }
                Ok(None)
            }
            DeviceMessage::Detach { session } => self.detach(number, &session),
            DeviceMessage::Request {
                session,
                id,
                command,
            } => self.request(number, &session, id, |tag| {
                wire::tagged_command(command, tag)
            }),
            // Tagged with the attachment, so its answer reaches only it.
            DeviceMessage::Desktop {
                session,
                id,
                payload,
            } => self.request(number, &session, id, |tag| {
                wire::desktop_command(&payload, tag)
            }),
            DeviceMessage::Answer {
                session,
                id,
                answer,
            } => {
                let mut state = self.state.lock().unwrap();
                let attachment = state
                    .client(number)
                    .and_then(|client| client.attached.iter_mut().find(|a| a.session == session));
                let Some(attachment) = attachment else {
                    return Err(NOT_ATTACHED.into());
                };
                attachment.used = Instant::now();
                let found = state.session(&session).ok_or(NO_SESSION)?;
                answer_question(found, &id, answer)?;
                state.touched(&session);
                Ok(None)
            }
            DeviceMessage::Tailnet { enabled } => {
                only_here("switch listening on the tailnet")?;
                match enabled {
                    // Every local client hears the `hosting` that follows.
                    Some(enabled) => {
                        self.apply_tailnet(Some(enabled));
                        Ok(None)
                    }
                    None => Ok(Some(self.hosting_message())),
                }
            }
            DeviceMessage::Web { enabled, port } => {
                only_here("switch phone access")?;
                if enabled.is_none() && port.is_none() {
                    return Ok(Some(self.hosting_message()));
                }
                // Every local client hears the `hosting` that follows.
                self.apply_web(enabled, port);
                Ok(None)
            }
            DeviceMessage::MakeHost { machines } => {
                owner("make this machine the host")?;
                self.change_role(|role| role.make_host(machines))
            }
            DeviceMessage::Machines => {
                unpaired("read the machine list")?;
                Ok(Some(wire::machine_list(self.role.lock().unwrap().list())))
            }
            DeviceMessage::PutMachines { machines } => {
                owner("change the machine list")?;
                self.change_role(|role| role.put(machines))
            }
            DeviceMessage::StepDown { host } => {
                owner("change which machine is the host")?;
                self.change_role(|role| role.step_down(host))
            }
            // An ntfy topic's URL is as good as a password: read only by
            // whoever may change it.
            DeviceMessage::Notify { ntfy } => {
                owner("change its notifications")?;
                let dir = &self.paths.dir;
                let mut channels = crate::notify::Channels::load(dir);
                if let Some(ntfy) = ntfy {
                    channels = channels.with_ntfy(ntfy);
                    channels.save(dir).map_err(|error| format!("{error:#}"))?;
                }
                let phones = crate::push::Store::load(dir).list().len();
                Ok(Some(wire::notify_status(&channels.status(phones))))
            }
            // Running a program here is the owner's (`Via::runs_programs`).
            DeviceMessage::Exec { id, exec } => {
                if via().is_some_and(Via::runs_programs) {
                    Ok(self.exec(number, id, exec))
                } else {
                    Ok(Some(wire::exec_error(&id, NOT_OWNER_EXEC)))
                }
            }
            // This machine's memory is its owner's, as running a program
            // here is; read on a thread of its own, as an exec runs.
            DeviceMessage::Engram { id, read } => {
                if !via().is_some_and(Via::runs_programs) {
                    return Err(NOT_OWNER_ENGRAM.into());
                }
                self.answer_apart(number, "engram", move |_| {
                    match crate::engram::read(&read) {
                        Ok(answer) => wire::engram_result(&id, &answer),
                        Err(error) => json!({"type": "error", "id": id, "message": error}),
                    }
                })
                .map(|()| None)
                .map_err(|error| format!("could not read Engram: {error}"))
            }
            // This machine's files are its owner's too: listed and read,
            // never written, on a thread of their own.
            DeviceMessage::FsList {
                id,
                path,
                show_ignored,
            } => {
                if !via().is_some_and(Via::runs_programs) {
                    return Err(NOT_OWNER_FILES.into());
                }
                self.answer_apart(number, "fs-list", move |_| {
                    match crate::files::list(&path, show_ignored) {
                        Ok(entries) => wire::fs_list_result(&id, &entries),
                        Err(error) => json!({"type": "error", "id": id, "message": error}),
                    }
                })
                .map(|()| None)
                .map_err(|error| format!("could not list it: {error}"))
            }
            DeviceMessage::FsRead { id, path, limit } => {
                if !via().is_some_and(Via::runs_programs) {
                    return Err(NOT_OWNER_FILES.into());
                }
                self.answer_apart(number, "fs-read", move |_| {
                    match crate::files::read(&path, limit) {
                        Ok(file) => wire::fs_read_result(&id, &file),
                        Err(error) => json!({"type": "error", "id": id, "message": error}),
                    }
                })
                .map(|()| None)
                .map_err(|error| format!("could not read it: {error}"))
            }
            // Signing in to a provider here writes this machine's
            // credentials: the owner's, as running a program here is.
            DeviceMessage::LoginOpen { id } => {
                if !via().is_some_and(Via::runs_programs) {
                    return Err(NOT_OWNER_LOGIN.into());
                }
                let connection = self
                    .state
                    .lock()
                    .unwrap()
                    .client(number)
                    .map(|client| client.connection.clone())
                    .ok_or("the client's connection is closed")?;
                self.logins.open(number, &id, connection).map(|()| None)
            }
            DeviceMessage::LoginInput { id, request } => {
                if !via().is_some_and(Via::runs_programs) {
                    return Err(NOT_OWNER_LOGIN.into());
                }
                self.logins.input(number, &id, &request).map(|()| None)
            }
            DeviceMessage::LoginClose { id } => {
                if !via().is_some_and(Via::runs_programs) {
                    return Err(NOT_OWNER_LOGIN.into());
                }
                self.logins.close(number, &id).map(|()| None)
            }
            // Sent on a thread of its own: a slow service holds up nothing
            // else this client asked for.
            DeviceMessage::NotifyTest { channel } => {
                owner("change its notifications")?;
                let server = self.clone();
                std::thread::Builder::new()
                    .name("notify-test".into())
                    .spawn(move || {
                        let outcome = crate::notify::test(&server.paths.dir, channel);
                        let reply = wire::notify_tested(channel, &outcome);
                        if let Some(client) = server.state.lock().unwrap().client(number) {
                            let _ = client.connection.send(&reply);
                        }
                    })
                    .map_err(|error| format!("could not send a test: {error}"))?;
                Ok(None)
            }
        }
    }

    /// Run `exec` for client `number` on a thread of its own, so its other
    /// messages go on meanwhile, and answer it under `id` once it ends;
    /// `exec_error` now when no thread can run it. It is stopped when the
    /// client's connection closes (it left, or was revoked).
    fn exec(self: &Arc<Self>, number: u64, id: String, exec: wire::Exec) -> Option<Value> {
        let answer_id = id.clone();
        let spawned = self.answer_apart(number, "exec", move |connection| {
            let gone = || connection.incoming().is_closed();
            match crate::exec::run(&exec, gone) {
                Ok(output) => wire::exec_result(&answer_id, &output),
                Err(error) => wire::exec_error(&answer_id, &error),
            }
        });
        match spawned {
            Ok(()) => None,
            Err(error) => Some(wire::exec_error(&id, &format!("could not run it: {error}"))),
        }
    }

    /// Make client `number`'s answer with `work` on a thread named `name`,
    /// so its other messages go on meanwhile, and send it once made; why
    /// not when no thread can make it. Nothing when the client is gone.
    fn answer_apart(
        self: &Arc<Self>,
        number: u64,
        name: &str,
        work: impl FnOnce(&Connection) -> Value + Send + 'static,
    ) -> std::io::Result<()> {
        let client = {
            let mut state = self.state.lock().unwrap();
            state
                .client(number)
                .map(|client| (client.connection.clone(), client.exec_turn.clone()))
        };
        let Some((connection, turn)) = client else {
            return Ok(());
        };
        std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                let reply = work(&connection);
                // Its turn, then once the client caught up, as a forwarder
                // waits: answers ending together never pile up unread
                // past the connection's bound, which would close it.
                let _turn = turn.lock().unwrap();
                while connection.unsent() > WINDOW && !connection.incoming().is_closed() {
                    std::thread::sleep(WAIT_STEP);
                }
                let _ = connection.send(&reply);
            })
            .map(drop)
    }

    /// Write client `number`'s command to attached `session`'s agent, its
    /// response to come back under the client's `id`; `command` is given
    /// the attachment's number.
    fn request(
        &self,
        number: u64,
        session: &str,
        id: String,
        command: impl FnOnce(u64) -> Result<Value, String>,
    ) -> Result<Option<Value>, String> {
        let mut state = self.state.lock().unwrap();
        let attachment = state
            .client(number)
            .and_then(|client| client.attached.iter_mut().find(|a| a.session == session))
            .ok_or(NOT_ATTACHED)?;
        attachment.used = Instant::now();
        let command = command(attachment.number)?;
        let process = attachment
            .process
            .upgrade()
            .ok_or("that session's agent stopped")?;
        // Held while the command is written, so its response can't reach
        // the forwarder before its id is known.
        let mut pending = attachment.pending.lock().unwrap();
        let ours = process.relay(command).map_err(|err| format!("{err:#}"))?;
        pending.insert(ours, id);
        Ok(None)
    }

    /// Ask the client attached to `session` with `panes` that used it last
    /// to do `op` on the panes of the tab showing it, when `token` is the
    /// session's; client `number` is answered `pane_done` (the client's
    /// answer as it sent it) or `error` under `id` once that client
    /// answers, leaves, or the op's wait ([`wire::pane_wait`]) passes.
    fn pane(
        self: &Arc<Self>,
        number: u64,
        id: String,
        session: &str,
        token: &str,
        op: PaneOp,
    ) -> Result<(), String> {
        use subtle::ConstantTimeEq as _;
        let host_id = format!("pane-{}", self.next());
        let (outcome, waiting) = mpsc::channel();
        let chosen = {
            let mut state = self.state.lock().unwrap();
            let found = state.session(session).ok_or(NO_SESSION)?;
            if !bool::from(found.pane_token.as_bytes().ct_eq(token.as_bytes())) {
                return Err("this session's pane token doesn't match".into());
            }
            let chosen = state
                .clients
                .iter()
                .filter(|client| client.via.runs_programs())
                .filter_map(|client| {
                    let attachment = client
                        .attached
                        .iter()
                        .find(|a| a.session == session && a.panes)?;
                    Some((attachment.used, client))
                })
                .max_by_key(|(used, _)| *used)
                .map(|(_, client)| client)
                .ok_or("no Gentle Shell Desktop is showing this session")?;
            // Registered before it is sent, and while the client is listed:
            // one leaving drops it (`serve_client`).
            self.panes
                .lock()
                .unwrap()
                .insert(host_id.clone(), (chosen.number, outcome));
            chosen.connection.clone()
        };
        // Sent with the state free: a slow client holds up no one else.
        if let Err(error) = chosen.send(&wire::pane_request(&host_id, session, &op)) {
            self.panes.lock().unwrap().remove(&host_id);
            return Err(format!("could not ask the app: {error:#}"));
        }
        let server = self.clone();
        let wait = host_id.clone();
        let timeout = (self.pane_wait)(&op);
        let said = wire::pane_wait(&op).as_secs();
        let spawned = self.answer_apart(number, "pane", move |_| {
            let outcome = waiting.recv_timeout(timeout);
            server.panes.lock().unwrap().remove(&wait);
            let reason = match outcome {
                Ok(Ok(ok)) => return wire::pane_done(&id, &ok),
                Ok(Err(reason)) => reason,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    format!("the app didn't answer within {said} seconds")
                }
                // The server stopping closes the app's connection too.
                Err(mpsc::RecvTimeoutError::Disconnected) if server.stopping() => {
                    "gentle-shell-server stopped before answering".into()
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    "the app showing this session went away".into()
                }
            };
            json!({"type": "error", "id": id, "message": reason})
        });
        spawned.map_err(|error| {
            self.panes.lock().unwrap().remove(&host_id);
            format!("could not wait for the app: {error}")
        })
    }

    /// Start an agent in `cwd` (`~` is this account's home), by `launch`
    /// when given, resuming `resume`; list it and save it.
    fn open(
        self: &Arc<Self>,
        cwd: &str,
        launch: Option<Launch>,
        resume: Option<String>,
    ) -> Result<String, String> {
        let cwd = folder(cwd)?;
        let title = folder_title(&cwd);
        let id = saved::new_id();
        eprintln!("session {id}: started in {}", cwd.display());
        self.start(Start {
            id: id.clone(),
            title,
            cwd,
            launch,
            bot_id: None,
            resume,
            restored: false,
        })?;
        Ok(id)
    }

    fn assignment_run(
        self: &Arc<Self>,
        bot_id: &str,
        assignment_id: &str,
        start: bool,
    ) -> Result<Option<Run>, String> {
        let bot = assignments::definition(&self.paths, bot_id)?;
        let history = self.paths.bot_assignments(bot_id);
        let (assignment, mut run, cwd, spec) = {
            let mut launching = self.assignment_writes.lock().unwrap();
            let assignment = assignments::list(&history, bot_id)?
                .into_iter()
                .find(|record| record.id == assignment_id)
                .ok_or("private bot assignment not found")?;
            let stored = assignments::run(&history, assignment_id)?;
            if !start || stored.as_ref().is_some_and(|run| run.session_id.is_some()) {
                return Ok(stored);
            }
            let prepare = || {
                let cwd = folder(&bot.spec.cwd)
                    .map_err(|_| "the bot workspace is unavailable".to_owned())?;
                let spec = bot_backend(&cwd)?;
                Ok::<_, String>((cwd, spec))
            };
            let (cwd, spec) = match prepare() {
                Ok(prepared) => prepared,
                Err(reason) => {
                    assignments::save_run(
                        &history,
                        assignment_id,
                        &Run {
                            session_id: None,
                            outcome: Outcome::NotDelivered(reason.clone()),
                        },
                    )?;
                    return Err(reason);
                }
            };
            let run = Run {
                session_id: Some(saved::new_id()),
                outcome: Outcome::NotDelivered("the assignment prompt was not sent".into()),
            };
            assignments::save_run(&history, assignment_id, &run)?;
            launching.insert(assignment_id.to_owned());
            (assignment, run, cwd, spec)
        };
        // Until it is a session or has failed, rotation keeps it.
        let result = self.launch_assignment(bot, &history, assignment, &mut run, cwd, spec);
        self.assignment_writes.lock().unwrap().remove(assignment_id);
        result.map(|()| Some(run))
    }

    fn launch_assignment(
        self: &Arc<Self>,
        bot: wire::BotDefinition,
        history: &Path,
        assignment: wire::BotAssignment,
        run: &mut Run,
        cwd: PathBuf,
        spec: LaunchSpec,
    ) -> Result<(), String> {
        let (bot_id, assignment_id) = (bot.id.as_str(), assignment.id.as_str());
        let session_id = run.session_id.clone().expect("the launch is reserved");
        let save_outcome = |run: &mut Run, outcome| {
            run.outcome = outcome;
            let _write = self.assignment_writes.lock().unwrap();
            assignments::save_run(history, assignment_id, run)
        };
        let launch = || {
            // A bot's agent isn't told a pane token: it can't control panes.
            let pane_token = local::token().map_err(|err| format!("{err:#}"))?;
            let (process, incoming, file) = self.spawn_bot(&spec, bot_id, None)?;
            let start = Start {
                id: session_id,
                title: bot.spec.name,
                cwd,
                launch: None,
                bot_id: Some(bot_id.to_owned()),
                resume: Some(file),
                restored: false,
            };
            self.save_bot_conversation(&start)?;
            Ok::<_, String>((start, process, incoming, pane_token))
        };
        let (start, process, incoming, pane_token) = match launch() {
            Ok(launch) => launch,
            Err(reason) => {
                save_outcome(run, Outcome::NotDelivered(reason.clone()))?;
                return Err(reason);
            }
        };
        // First save the native conversation path, then mark the send as
        // uncertain before touching stdin.
        save_outcome(run, Outcome::Unconfirmed)?;
        if self.stopping() {
            let reason = "the server is stopping";
            save_outcome(run, Outcome::NotDelivered(reason.into()))?;
            return Err(reason.into());
        }
        let message = format!(
            "Bot instructions:\n{}\n\nAssignment:\n{}",
            bot.spec.instructions, assignment.text
        );
        let delivered = process
            .request_blocking(json!({"type":"prompt", "message":message}), FILE_DEADLINE)
            .is_ok();
        self.register(start, process, incoming, pane_token)?;
        if delivered {
            save_outcome(run, Outcome::Delivered)?;
        }
        Ok(())
    }

    /// Where an earlier version kept this bot's conversations.
    fn legacy_bot_sessions(&self, bot_id: &str) -> Option<PathBuf> {
        let state = dunce::canonicalize(&self.paths.dir).ok()?;
        Some(state.join(format!("bot-profiles/{bot_id}/agent/sessions")))
    }

    fn save_bot_conversation(&self, start: &Start) -> Result<(), String> {
        let path = self.saved_path();
        let mut state = self.state.lock().unwrap();
        if state.stopping {
            return Err("the server is stopping".into());
        }
        state.parked_bots.push((
            Saved {
                id: start.id.clone(),
                title: start.title.clone(),
                cwd: start.cwd.display().to_string(),
                session_file: start.resume.clone(),
                launch: None,
                bot_id: start.bot_id.clone(),
            },
            None,
        ));
        if let Err(error) = state.save(&path).and_then(|()| saved::sync_parent(&path)) {
            state.parked_bots.pop();
            eprintln!("could not save the bot conversation: {error:#}");
            return Err("could not save the bot conversation before delivery".into());
        }
        Ok(())
    }

    /// Start the agent from `spec`, the account's ordinary launch, in the
    /// permission mode any session of the account starts in, and check its
    /// conversation file before exposing it or sending any assignment text.
    fn spawn_bot(
        &self,
        spec: &LaunchSpec,
        bot_id: &str,
        resume: Option<&str>,
    ) -> Result<(Arc<PiProcess>, async_channel::Receiver<Incoming>, String), String> {
        let legacy = resume.and_then(|_| self.legacy_bot_sessions(bot_id));
        let mut spec = spec.clone();
        if let Some(file) = resume {
            if !bot_conversation(legacy.as_deref(), file, true) {
                return Err(
                    "the bot conversation file is unavailable in this account's sessions folder"
                        .into(),
                );
            }
            spec.args.extend(["--session".into(), file.to_owned()]);
        }
        let (process, incoming) = PiProcess::spawn(&spec).map_err(|err| format!("{err:#}"))?;
        let file_error =
            "the bot session did not report a conversation in this account's sessions folder";
        let state = process
            .request_blocking(json!({"type":"get_state"}), FILE_DEADLINE)
            .map_err(|_| file_error)?;
        let file = state.data["sessionFile"]
            .as_str()
            .filter(|file| {
                bot_conversation(legacy.as_deref(), file, resume.is_some())
                    && resume.is_none_or(|want| want == *file)
            })
            .ok_or(file_error)?;
        Ok((process, incoming, file.to_owned()))
    }

    /// Start an agent in `cwd` as the server resolves `gentle-shell`, with
    /// what a local tab's `launch` adds (its allowed variables, the app's
    /// instructions, extensions and toolchain folders), resuming the
    /// conversation in `resume`. It is told its session `id` and pane
    /// `token`, finds `gentle-pane` first on its PATH and is told how to
    /// use it.
    fn spawn_agent(
        &self,
        cwd: &std::path::Path,
        launch: Option<&Launch>,
        resume: Option<&str>,
        (id, token): (&str, &str),
    ) -> Result<(Arc<PiProcess>, async_channel::Receiver<Incoming>), String> {
        let mut spec = match launch {
            Some(launch) => pi_rpc::resolve_backend_with(cwd, &launch.options()),
            None => pi_rpc::resolve_backend(cwd),
        }
        .map_err(|err| format!("{err:#}"))?;
        if let Some(launch) = launch {
            spec.env.extend(
                launch
                    .env
                    .iter()
                    .map(|(key, value)| (key.clone(), value.into())),
            );
        }
        if let Some(file) = resume {
            spec.args.push("--session".into());
            spec.args.push(file.to_string());
        }
        // Every agent, after the launch's own instructions (Pi appends each
        // in order): a remote app's `open` carries no launch, so this file is
        // that agent's only guidance. Skipped when this run couldn't write it
        // and the shim, or when it is gone since (Pi would read a missing
        // path as the prompt's text).
        if let Some(guidance) = self.pane_guidance.as_ref().filter(|path| path.is_file()) {
            spec.args.push("--append-system-prompt".into());
            spec.args.push(guidance.to_string_lossy().into_owned());
        }
        spec.env.push(("GENTLE_SHELL_SESSION".into(), id.into()));
        spec.env
            .push(("GENTLE_SHELL_PANE_TOKEN".into(), token.into()));
        // The PATH the agent gets is the last one given; the child's own
        // when none is.
        let bin = self.paths.dir.join("bin");
        let path = match spec.env.iter().rposition(|(key, _)| key == "PATH") {
            Some(at) => &mut spec.env[at].1,
            None => {
                spec.env.push(("PATH".into(), pi_rpc::child_path()));
                &mut spec.env.last_mut().expect("just pushed").1
            }
        };
        let dirs = std::iter::once(bin).chain(std::env::split_paths(&*path).collect::<Vec<_>>());
        match std::env::join_paths(dirs) {
            Ok(joined) => *path = joined,
            Err(error) => eprintln!("gentle-pane is not on the agent's PATH: {error}"),
        }
        PiProcess::spawn(&spec).map_err(|err| format!("{err:#}"))
    }

    /// Start a session's agent as `start` says, then list and save it and
    /// follow its agent.
    fn start(self: &Arc<Self>, mut start: Start) -> Result<(), String> {
        let pane_token = local::token().map_err(|err| format!("{err:#}"))?;
        let (process, incoming) = if let Some(bot_id) = &start.bot_id {
            let spec = bot_backend(&start.cwd)?;
            let (process, incoming, file) =
                self.spawn_bot(&spec, bot_id, start.resume.as_deref())?;
            start.resume = Some(file);
            (process, incoming)
        } else {
            self.spawn_agent(
                &start.cwd,
                start.launch.as_ref(),
                start.resume.as_deref(),
                (&start.id, &pane_token),
            )?
        };
        self.register(start, process, incoming, pane_token)
    }

    /// List and save session `start`, run by `process`, and follow its
    /// agent; `pane_token` is the one its agent was told, if any.
    fn register(
        self: &Arc<Self>,
        start: Start,
        process: Arc<PiProcess>,
        incoming: async_channel::Receiver<Incoming>,
        pane_token: String,
    ) -> Result<(), String> {
        let id = start.id;
        {
            let mut state = self.state.lock().unwrap();
            if state.stopping {
                process.shutdown(STOP_GRACE);
                return Err("the server is stopping".into());
            }
            state.sessions.push(Session {
                id: id.clone(),
                title: start.title,
                cwd: start.cwd,
                process,
                generation: 0,
                launch: start.launch,
                bot_id: start.bot_id,
                questions: Vec::new(),
                running: false,
                background: Default::default(),
                ended: None,
                closing: false,
                closed: None,
                activity: Activity::Idle,
                since: now_ms(),
                session_file: start.resume,
                restored: start.restored,
                named: false,
                pane_token,
            });
            state.parked_bots.retain(|(saved, _)| saved.id != id);
            state.persist(&self.saved_path());
            state.announce();
        }
        self.follow_later(&id, 0, incoming)?;
        self.remember_file_later(&id);
        Ok(())
    }

    /// Follow generation `generation` of session `id`'s agent on a thread.
    fn follow_later(
        self: &Arc<Self>,
        id: &str,
        generation: u64,
        incoming: async_channel::Receiver<Incoming>,
    ) -> Result<(), String> {
        let server = self.clone();
        let session = id.to_string();
        std::thread::Builder::new()
            .name(format!("session-{id}"))
            .spawn(move || server.follow(&session, generation, &incoming))
            .map(|_| ())
            .map_err(|err| err.to_string())
    }

    /// Stop session `id`'s agent and start it again in `cwd`, by `launch`
    /// (else as it was started), resuming `resume`, under the same id.
    /// Every client attached is told `detached` once the new agent runs, so
    /// it attaches again to it; one that failed to start leaves the session
    /// listed as `error`, with why.
    fn restart(
        self: &Arc<Self>,
        id: &str,
        cwd: &str,
        launch: Option<Launch>,
        resume: Option<String>,
    ) -> Result<(), String> {
        let cwd = folder(cwd)?;
        // Out of the way first: the attachments end quietly, and the old
        // agent's exit is no failure.
        let (old, launch, bot, resume, attached, token) = {
            let mut state = self.state.lock().unwrap();
            let session = state.session(id).ok_or(NO_SESSION)?;
            let token = session.pane_token.clone();
            let (bot, resume) = if let Some(bot_id) = session.bot_id.clone() {
                if launch.is_some() {
                    return Err("a bot session does not accept a launch override".into());
                }
                let file = session
                    .session_file
                    .as_ref()
                    .ok_or("the bot conversation file is unavailable")?;
                if cwd != session.cwd || resume.as_ref().is_some_and(|resume| resume != file) {
                    return Err(
                        "a bot session restarts in its original workspace and conversation".into(),
                    );
                }
                if !bot_conversation(self.legacy_bot_sessions(&bot_id).as_deref(), file, true) {
                    return Err(
                        "the bot conversation file is unavailable in this account's sessions folder"
                            .into(),
                    );
                }
                (Some((bot_backend(&cwd)?, bot_id)), Some(file.clone()))
            } else {
                (None, resume)
            };
            session.closing = true;
            // Restarted: a close waiting to stop it is undone.
            session.closed = None;
            session.generation += 1;
            let launch = if bot.is_some() {
                None
            } else {
                launch.or_else(|| session.launch.clone())
            };
            let old = session.process.clone();
            let mut attached = Vec::new();
            for client in &mut state.clients {
                client.attached.retain(|attachment| {
                    if attachment.session != id {
                        return true;
                    }
                    attachment.gate.close();
                    attached.push(client.connection.clone());
                    false
                });
            }
            (old, launch, bot, resume, attached, token)
        };
        // The conversation file is written by one agent at a time.
        old.shutdown(STOP_GRACE);
        for _ in 0..(STOP_GRACE.as_millis() / 50 + 20) {
            if old.ended() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let spawned = match bot {
            Some((spec, bot_id)) => self
                .spawn_bot(&spec, &bot_id, resume.as_deref())
                .map(|(process, incoming, _)| (process, incoming)),
            None => self.spawn_agent(&cwd, launch.as_ref(), resume.as_deref(), (id, &token)),
        };
        let mut state = self.state.lock().unwrap();
        let Some(session) = state.session(id) else {
            // Closed meanwhile.
            if let Ok((process, _)) = spawned {
                process.shutdown(STOP_GRACE);
            }
            return Err(NO_SESSION.into());
        };
        session.closing = false;
        session.questions.clear();
        session.running = false;
        session.restored = false;
        session.cwd = cwd;
        session.launch = launch;
        let generation = session.generation;
        let started = match spawned {
            Ok((process, incoming)) => {
                session.process = process;
                session.ended = None;
                session.session_file = resume;
                Some(incoming)
            }
            Err(why) => {
                session.ended = Some(format!("could not start the agent again: {why}"));
                None
            }
        };
        state.refresh(id);
        state.persist(&self.saved_path());
        state.announce();
        for connection in attached {
            let _ = connection.send(&wire::detached(id, "the session's agent restarted"));
        }
        drop(state);
        eprintln!("session {id}: restarted");
        if let Some(incoming) = started {
            self.follow_later(id, generation, incoming)?;
            self.remember_file_later(id);
        }
        Ok(())
    }

    /// Read session `id`'s agent stream until it exits: its dialogs, its
    /// stderr to the log, and its end.
    fn follow(
        self: &Arc<Self>,
        id: &str,
        generation: u64,
        incoming: &async_channel::Receiver<Incoming>,
    ) {
        let mut exit = None;
        while let Ok(item) = incoming.recv_blocking() {
            match item {
                Incoming::Ui(request) if request.method.is_dialog() => {
                    if let Some(timeout) = request.timeout {
                        self.expire_later(id, request.id.clone(), timeout);
                    }
                    let mut state = self.state.lock().unwrap();
                    if let Some(session) = state.live(id, generation) {
                        session.questions.push(request);
                        state.touched(id);
                    }
                }
                Incoming::Event(event) => {
                    let mut state = self.state.lock().unwrap();
                    let mut retitled = false;
                    if let Some(session) = state.live(id, generation) {
                        match event["type"].as_str() {
                            Some("agent_start") => {
                                session.running = true;
                                // It runs again: no longer just restored.
                                // The list goes out below, as it starts
                                // working.
                                session.restored = false;
                            }
                            // A subagent or job it started, or one ending:
                            // its tool's result, then its notice.
                            Some("tool_execution_end")
                                if note_background(
                                    &mut session.background,
                                    &event["result"]["details"],
                                ) => {}
                            Some("message_end")
                                if event["message"]["role"] == "custom"
                                    && note_background(
                                        &mut session.background,
                                        &event["message"]["details"],
                                    ) => {}
                            Some("agent_settled") => {
                                session.running = false;
                                // An aborted run ends its dialogs, as the
                                // taps take it (`PiProcess::tap`).
                                if event["aborted"] == true {
                                    session.questions.clear();
                                }
                                // A run may have started its conversation
                                // file, or another one (`/new`, `/resume`).
                                self.remember_file_later(id);
                            }
                            Some("session_info_changed") => {
                                retitled = event["name"]
                                    .as_str()
                                    .is_some_and(|name| session.rename(name));
                            }
                            // Until it is named, the first prompt says what
                            // it is about.
                            Some("message_end")
                                if event["message"]["role"] == "user"
                                    && !session.named
                                    && session.title == folder_title(&session.cwd) =>
                            {
                                if let Some(title) = prompt_title(&event["message"]["content"]) {
                                    session.title = title;
                                    retitled = true;
                                }
                            }
                            _ => continue,
                        }
                        if retitled {
                            state.persist(&self.saved_path());
                            state.announce();
                        }
                        state.touched(id);
                    }
                }
                Incoming::Stderr(line) => eprintln!("session {id}: {line}"),
                Incoming::Exited(code) => {
                    eprintln!("session {id}: agent exited ({code:?})");
                    exit = Some(code);
                    break;
                }
                Incoming::Ui(_) => {}
            }
        }
        let mut state = self.state.lock().unwrap();
        let stopping = state.stopping;
        // Gone already when the server stops.
        let Some(session) = state.live(id, generation) else {
            return;
        };
        match ended_by(exit, session.closing || stopping) {
            None => {
                state.sessions.retain(|session| session.id != id);
                state.persist(&self.saved_path());
            }
            Some(why) => {
                session.ended = Some(why);
                session.running = false;
                session.background.clear();
                session.questions.clear();
                state.refresh(id);
            }
        }
        state.announce();
    }

    /// Client `number` stops following `session`, which runs on.
    fn detach(&self, number: u64, session: &str) -> Result<Option<Value>, String> {
        let mut state = self.state.lock().unwrap();
        let client = state.client(number).ok_or(NOT_ATTACHED)?;
        let at = client
            .attached
            .iter()
            .position(|attachment| attachment.session == session)
            .ok_or(NOT_ATTACHED)?;
        client.attached.remove(at);
        Ok(Some(wire::detached(session, "the client detached")))
    }

    /// Stop session `id`'s agent once `after` passes, unless its close was
    /// undone meanwhile (an attach, a restart), replaced, or overtaken by a
    /// close without undo. Undone or replaced, the close's sender is
    /// dropped, which wakes this timer to end at once.
    fn close_later(self: &Arc<Self>, id: &str, cancelled: mpsc::Receiver<()>, after: Duration) {
        let server = Arc::downgrade(self);
        let id = id.to_string();
        std::thread::spawn(move || {
            if !matches!(
                cancelled.recv_timeout(after),
                Err(mpsc::RecvTimeoutError::Timeout)
            ) {
                return;
            }
            let Some(server) = server.upgrade() else {
                return;
            };
            let mut state = server.state.lock().unwrap();
            // Still its close: undone or replaced since, the sender is gone.
            let current = matches!(cancelled.try_recv(), Err(mpsc::TryRecvError::Empty));
            let pending = state.session(&id).filter(|s| current && !s.closing);
            let Some(session) = pending else {
                return;
            };
            eprintln!("session {id}: closed");
            if session.ended.is_some() {
                // Its agent stopped on its own meanwhile.
                state.sessions.retain(|s| s.id != id);
                state.announce();
            } else {
                session.closing = true;
                session.process.shutdown(STOP_GRACE);
            }
        });
    }

    /// Resolve the dialog `question` of session `id` as unanswered once its
    /// `timeout` (ms) passes, as the agent itself does then.
    fn expire_later(self: &Arc<Self>, id: &str, question: String, timeout: u64) {
        let server = Arc::downgrade(self);
        let id = id.to_string();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(timeout));
            let Some(server) = server.upgrade() else {
                return;
            };
            let mut state = server.state.lock().unwrap();
            if let Some(session) = state.session(&id) {
                let open = session.questions.len();
                session.questions.retain(|q| q.id != question);
                if session.questions.len() < open {
                    session.process.expire_ui(&question);
                    state.touched(&id);
                }
            }
        });
    }

    /// Attach client `number` to `session`: a tap on its agent, and the
    /// requests whose answers make the snapshot, before any record goes.
    /// With `panes` it controls the panes of the tab that shows the
    /// session when its agent asks.
    fn attach(self: &Arc<Self>, number: u64, session: String, panes: bool) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        let process = match state.session(&session) {
            None => return Err(NO_SESSION.into()),
            Some(found) => match &found.ended {
                Some(why) => return Err(format!("that session's agent stopped: {why}")),
                None => found.process.clone(),
            },
        };
        let client = state.client(number).ok_or(NOT_ATTACHED)?;
        if client.attached.iter().any(|a| a.session == session) {
            return Err("this client is already attached to that session".into());
        }
        let (sink, records) = async_channel::bounded(BACKLOG);
        process.tap(sink);
        let asked = (|| {
            let messages = process.relay(json!({"type": "get_messages"}))?;
            anyhow::Ok((messages, process.relay(json!({"type": "get_state"}))?))
        })();
        let (messages, state_id) = asked.map_err(|err| format!("{err:#}"))?;
        let serial = self.next();
        let pending = Pending::default();
        let gate = Gate::default();
        let forwarder = Forwarder {
            session: session.clone(),
            tag: serial,
            connection: client.connection.clone(),
            records: records.clone(),
            pending: pending.clone(),
            gate: gate.clone(),
            process: Arc::downgrade(&process),
        };
        client.attached.push(Attachment {
            session: session.clone(),
            number: serial,
            pending,
            gate,
            process: Arc::downgrade(&process),
            records,
            panes,
            used: Instant::now(),
        });
        // Attached again: a close waiting to stop it is undone.
        if let Some(found) = state.session(&session)
            && found.closed.take().is_some()
        {
            eprintln!("session {session}: close undone");
            state.persist(&self.saved_path());
            state.announce();
        }
        drop(state);
        let server = self.clone();
        std::thread::Builder::new()
            .name("forward".into())
            .spawn(move || {
                let end = forwarder.run(&messages, &state_id);
                server.ended(number, serial, end);
            })
            .map(|_| ())
            .map_err(|err| err.to_string())
    }

    /// Attachment `serial` of client `number` stopped forwarding: a client
    /// that fell behind is dropped, one whose agent stopped is told.
    fn ended(&self, number: u64, serial: u64, end: End) {
        let mut state = self.state.lock().unwrap();
        let Some(client) = state.client(number) else {
            return;
        };
        let Some(at) = client.attached.iter().position(|a| a.number == serial) else {
            return;
        };
        let attachment = client.attached.remove(at);
        match end {
            End::Stopped => {
                let detached = wire::detached(&attachment.session, "the session's agent stopped");
                let _ = client.connection.send(&detached);
            }
            End::Behind => state.clients.retain(|client| client.number != number),
            End::Detached => {}
        }
    }
}

/// `cwd` as typed, `~` expanded, if it is a folder.
pub(super) fn folder(cwd: &str) -> Result<PathBuf, String> {
    wire::resolve_folder(cwd, paths::home().as_deref())
}

/// A bot starts as `open` starts an agent with no launch of its own: the
/// account's `gentle-shell`, with its home and sign-ins.
fn bot_backend(cwd: &Path) -> Result<LaunchSpec, String> {
    pi_rpc::resolve_backend(cwd).map_err(|err| format!("{err:#}"))
}

/// [`bot_session_file`] in the account's sessions folder or, for a saved
/// conversation, in `legacy`.
fn bot_conversation(legacy: Option<&Path>, file: &str, existing: bool) -> bool {
    let sessions = pi_rpc::resolve_homes().agent.join("sessions");
    bot_session_file(&sessions, file, existing)
        || legacy.is_some_and(|root| bot_session_file(root, file, existing))
}

/// `file` is inside the `sessions` folder. The launcher may report a
/// not-yet-written file for a fresh conversation. No fallback to another
/// folder or a fresh conversation on resume.
fn bot_session_file(sessions: &Path, file: &str, existing: bool) -> bool {
    let mut path = sessions.to_path_buf();
    let Ok(relative) = Path::new(file).strip_prefix(&path) else {
        return false;
    };
    if relative.as_os_str().is_empty()
        || !relative
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
    {
        return false;
    }
    let mut parts = relative.components().peekable();
    while let Some(part) = parts.next() {
        path.push(part.as_os_str());
        let last = parts.peek().is_none();
        match std::fs::symlink_metadata(&path) {
            Ok(m) if if last { m.is_file() } else { m.is_dir() } => (),
            Err(error) if !existing && error.kind() == std::io::ErrorKind::NotFound => return true,
            _ => return false,
        }
    }
    true
}

/// What `browse` answers for `path` (empty is the home).
fn browse(path: &str) -> Result<(String, Vec<wire::FolderEntry>), String> {
    wire::read_folder(path, paths::home().as_deref())
}

/// Why an agent that stopped failed, or `None` when its end is no failure:
/// a client closed it, the server is stopping, or it exited with 0.
fn ended_by(exit: Option<Option<i32>>, asked: bool) -> Option<String> {
    match exit {
        _ if asked => None,
        Some(Some(0)) => None,
        Some(Some(code)) => Some(format!("the agent exited with code {code}")),
        Some(None) => Some("the agent was stopped by a signal".into()),
        None => Some("the agent's output ended".into()),
    }
}
/// Answer `session`'s open question `id`, when `answer` fits it.
fn answer_question(session: &mut Session, id: &str, answer: UiAnswer) -> Result<(), String> {
    let index = session
        .questions
        .iter()
        .position(|question| question.id == id)
        .ok_or("that question was already answered, or it expired")?;
    if !session.questions[index].method.accepts(&answer) {
        return Err("that answer does not fit the question".into());
    }
    session.questions.remove(index);
    session
        .process
        .respond_ui(id, answer)
        .map_err(|err| format!("{err:#}"))
}

/// Moves one session's records to one client, on a thread of its own.
struct Forwarder {
    session: String,
    /// The attachment's number: its Desktop requests' tag.
    tag: u64,
    connection: Arc<Connection>,
    records: async_channel::Receiver<Value>,
    pending: Pending,
    gate: Gate,
    process: Weak<PiProcess>,
}

impl Forwarder {
    /// Send the snapshot, then every record, until the client falls behind
    /// or the agent stops. `messages` and `state` are the ids of the
    /// `get_messages` and `get_state` requests sent after the tap began.
    fn run(self, messages: &str, state: &str) -> End {
        if let Err(end) = self.join(messages, state) {
            return end;
        }
        loop {
            let sent = match self.next() {
                Ok(record) => self.forward(record),
                Err(end) => Err(end),
            };
            if let Err(end) = sent {
                return end;
            }
        }
    }

    /// Records before the `get_messages` answer are in it, except the
    /// questions, which go in the snapshot; those after it wait until the
    /// `get_state` answer completes the snapshot, then follow it.
    fn join(&self, messages: &str, state: &str) -> Result<(), End> {
        let mut questions: Vec<Value> = Vec::new();
        let mut conversation = None;
        let mut held = Vec::new();
        loop {
            let record = self.next()?;
            let answers = |id: &str| record["type"] == "response" && record["id"] == id;
            match &conversation {
                None if answers(messages) => {
                    conversation = Some(record["data"]["messages"].clone());
                }
                None if is_question(&record) => questions.push(record),
                None if record["type"] == "extension_ui_response" => {
                    questions.retain(|question| question["id"] != record["id"]);
                }
                None if record["type"] != "response" => {}
                Some(conversation) if answers(state) => {
                    let snapshot = wire::snapshot(
                        &self.session,
                        conversation.clone(),
                        record["data"].clone(),
                        questions,
                    );
                    self.send(&snapshot)?;
                    for record in held {
                        self.forward(record)?;
                    }
                    return Ok(());
                }
                _ if held.len() == BACKLOG => return Err(End::Behind),
                _ => held.push(record),
            }
        }
    }

    /// The next record, or why there is none: a tap closed while its agent
    /// runs was full.
    fn next(&self) -> Result<Value, End> {
        if self.records.is_closed() && !self.stopped() {
            return Err(End::Behind);
        }
        self.records.recv_blocking().map_err(|_| {
            if self.stopped() {
                End::Stopped
            } else {
                End::Behind
            }
        })
    }

    fn stopped(&self) -> bool {
        self.process.upgrade().is_none_or(|process| process.ended())
    }

    /// Send `record` as the relay message it makes: a response to one of
    /// this client's requests with its id back, an answer as `resolved`,
    /// anything else as an event. Other clients' responses are not sent.
    fn forward(&self, record: Value) -> Result<(), End> {
        let message = match record["type"].as_str() {
            Some("response") => {
                let ours = record["id"].as_str().unwrap_or_default();
                let Some(id) = self.pending.lock().unwrap().remove(ours) else {
                    return Ok(());
                };
                wire::response(&self.session, &id, record)
            }
            Some("extension_ui_response") => {
                wire::resolved(&self.session, record["id"].as_str().unwrap_or_default())
            }
            // A Desktop answer, or an Agent UI event's outcome, reaches only
            // the attachment that asked.
            Some("extension_ui_request") => match wire::desktop_record(record, self.tag)
                .and_then(|record| wire::ui_outcome_record(record, self.tag))
            {
                Some(record) => wire::event(&self.session, record),
                None => return Ok(()),
            },
            _ => wire::event(&self.session, record),
        };
        self.send(&message)
    }

    /// Send `message` once the client has caught up to [`WINDOW`], unless
    /// its backlog overflows or its connection closes first.
    fn send(&self, message: &Value) -> Result<(), End> {
        while self.connection.unsent() > WINDOW {
            if self.connection.incoming().is_closed()
                || (self.records.is_closed() && !self.stopped())
            {
                return Err(End::Behind);
            }
            std::thread::sleep(WAIT_STEP);
        }
        self.gate.send(&self.connection, message)
    }
}

/// Whether `record` is a question the agent waits on: a dialog request.
fn is_question(record: &Value) -> bool {
    record["type"] == "extension_ui_request"
        && serde_json::from_value::<UiRequest>(record.clone())
            .is_ok_and(|request| request.method.is_dialog())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_works_while_a_subagent_or_job_it_started_runs() {
        let mut background = std::collections::BTreeSet::new();
        let agent = |status: &str| json!({"gentleAgents": {"taskId": "t1", "agent": "gentle-ai-worker", "status": status, "mode": "background"}});
        let job = |status: &str| json!({"gentleJobs": {"jobId": "job-1", "kind": "command", "status": status, "exitCode": null}});
        assert!(note_background(&mut background, &agent("running")));
        assert!(note_background(&mut background, &job("running")));
        assert!(
            !note_background(&mut background, &job("running")),
            "no change"
        );
        assert_eq!(background.len(), 2);
        assert!(note_background(&mut background, &agent("completed")));
        assert!(note_background(&mut background, &job("exited")));
        assert!(background.is_empty());
        // A subagent run to its end in the turn is never counted.
        assert!(!note_background(&mut background, &agent("failed")));
        assert!(!note_background(&mut background, &json!({"other": 1})));
    }

    #[test]
    fn a_folder_is_absolute_existing_and_may_start_at_home() {
        let temp = std::env::temp_dir();
        assert_eq!(
            folder(temp.to_str().unwrap()),
            Ok(dunce::canonicalize(&temp).unwrap())
        );
        assert!(folder("relative/dir").is_err());
        assert!(folder("/definitely/not/here/gentle").is_err());
        if let Some(home) = paths::home() {
            let home = dunce::canonicalize(home).unwrap();
            assert_eq!(folder("~"), Ok(home.clone()));
            assert_eq!(folder(" ~/ "), Ok(home));
        }
        // `~user` is not expanded.
        assert!(folder("~root-nobody-here").is_err());
    }

    #[test]
    fn guidance_that_cannot_replace_its_file_leaves_no_temporary_file() {
        let dir = std::env::temp_dir().join(format!("gss-guidance-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // A folder with something in it where the file goes: the rename fails.
        std::fs::create_dir_all(pane_guidance(&dir).join("inside")).unwrap();
        assert!(write_pane_guidance(&dir).is_err());
        let mut left: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        left.sort();
        assert_eq!(left, ["pane-instructions.md"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A server for tests in `gss-<name>-<pid>`, with `terminals`.
    #[cfg(unix)]
    fn test_server(name: &str, terminals: Option<crate::terminal::Terminals>) -> Arc<Server> {
        let paths =
            Paths::in_dir(&std::env::temp_dir().join(format!("gss-{name}-{}", std::process::id())));
        Arc::new(Server {
            state: Mutex::default(),
            assignment_writes: Mutex::default(),
            counter: AtomicU64::default(),
            pairing: Mutex::new(Pairing::load(&paths.dir, hello(terminals.is_some()))),
            tailnet: Mutex::new(Tailnet {
                switch: tailnet::Switch::load(&paths.dir),
                allow_identified: true,
                listening: None,
                error: None,
            }),
            role: Mutex::new(Role::load(&paths.dir)),
            instance: "test".into(),
            hub: Mutex::default(),
            terminals,
            logins: Arc::default(),
            panes: Mutex::default(),
            pane_wait: wire::pane_wait,
            pane_guidance: None,
            web: Mutex::new(Web {
                switch: tailnet::Switch::read(&paths.dir.join("web.json"), web::DEFAULT_PORT),
                local: false,
                running: None,
                error: None,
                retry: None,
            }),
            paths,
        })
    }

    /// A client admitted to `server` as `via`: its connection, the `hello`
    /// it got and the task serving it.
    #[cfg(unix)]
    fn join(server: &Arc<Server>, via: Via) -> (Connection, Value, std::thread::JoinHandle<()>) {
        let (peer, accepted) = std::os::unix::net::UnixStream::pair().unwrap();
        let client = Connection::plain(Stream::Unix(peer), "test".into()).unwrap();
        let accepted = Connection::plain(Stream::Unix(accepted), "test".into()).unwrap();
        let server = server.clone();
        let task = std::thread::spawn(move || server.admit(accepted, via, None));
        let hello = plain::greet(&client, HELLO_DEADLINE).unwrap().unwrap();
        (client, hello, task)
    }

    /// [`join`], once the server lists the client: its connection, its
    /// number and the task serving it.
    #[cfg(unix)]
    fn joined(server: &Arc<Server>, via: Via) -> (Connection, u64, std::thread::JoinHandle<()>) {
        let (client, _, task) = join(server, via);
        client.send(&json!({"type": "list"})).unwrap();
        assert_eq!(
            plain::first_message(&client, HELLO_DEADLINE).unwrap()["type"],
            "sessions"
        );
        let number = server.state.lock().unwrap().clients.last().unwrap().number;
        (client, number, task)
    }

    /// Session `id`, whose pane token is `token`, listed on `server`; its
    /// agent reads and never answers.
    #[cfg(unix)]
    fn quiet_session(server: &Server, id: &str, token: &str) -> Arc<PiProcess> {
        let spec = pi_rpc::LaunchSpec {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), "cat >/dev/null".into()],
            cwd: std::env::temp_dir(),
            env: Vec::new(),
            launcher: "/bin/sh".into(),
            bundled: None,
        };
        let (process, _) = PiProcess::spawn(&spec).unwrap();
        server.state.lock().unwrap().sessions.push(Session {
            id: id.into(),
            title: id.into(),
            cwd: std::env::temp_dir(),
            process: process.clone(),
            generation: 0,
            launch: None,
            bot_id: None,
            questions: Vec::new(),
            running: false,
            background: Default::default(),
            ended: None,
            closing: false,
            closed: None,
            activity: Activity::Idle,
            since: now_ms(),
            session_file: None,
            restored: false,
            named: false,
            pane_token: token.into(),
        });
        process
    }

    /// Client `number` attached to `session`, splitting panes or not, last
    /// using it at `used`; no records follow.
    #[cfg(unix)]
    fn attached(server: &Server, number: u64, session: &str, panes: bool, used: Instant) {
        let (_, records) = async_channel::bounded(1);
        let serial = server.next();
        let mut state = server.state.lock().unwrap();
        state.client(number).unwrap().attached.push(Attachment {
            session: session.into(),
            number: serial,
            pending: Pending::default(),
            gate: Gate::default(),
            process: Weak::new(),
            records,
            panes,
            used,
        });
    }

    /// A terminal `split` for session `s1` with `token`.
    #[cfg(unix)]
    fn split_with(token: &str) -> Value {
        let split = PaneOp::Split(pi_rpc::remote::pane::PaneSplit {
            kind: pi_rpc::remote::pane::PaneKind::Terminal,
            direction: None,
            cwd: Some("/w".into()),
            command: Vec::new(),
        });
        wire::pane("cli", "s1", token, &split)
    }

    /// Only this machine's programs may ask to split a session's pane: a
    /// session's agent runs here. Anyone else is refused before the
    /// session is looked at.
    #[cfg(unix)]
    #[test]
    fn only_this_machines_programs_ask_to_split_a_pane() {
        let server = test_server("pane-via", None);
        for via in [
            Via::Paired,
            Via::Tailnet { owner: true },
            Via::Tailnet { owner: false },
        ] {
            let (client, _, task) = join(&server, via);
            client.send(&split_with("t")).unwrap();
            assert_eq!(
                plain::first_message(&client, HELLO_DEADLINE).unwrap(),
                json!({"type": "error", "id": "cli", "session": "s1",
                    "message": "only a client on this machine may control a session's panes"}),
                "{via:?}"
            );
            drop(client);
            task.join().unwrap();
        }
    }

    /// A split needs a session that is there, its own token, and an app
    /// attached to it that splits panes; a phone attached isn't asked.
    #[cfg(unix)]
    #[test]
    fn a_pane_split_needs_the_session_its_token_and_an_app_showing_it() {
        let server = test_server("pane-refused", None);
        let (cli, cli_number, task) = joined(&server, Via::Local);
        let refused = |message: Value| {
            cli.send(&message).unwrap();
            let answer = plain::first_message(&cli, HELLO_DEADLINE).unwrap();
            assert_eq!(
                (&answer["type"], &answer["id"]),
                (&json!("error"), &json!("cli"))
            );
            answer["message"].as_str().unwrap().to_string()
        };
        assert_eq!(refused(split_with("t")), NO_SESSION);
        let process = quiet_session(&server, "s1", "right");
        for wrong in ["wrong", "righ", "right!"] {
            assert_eq!(
                refused(split_with(wrong)),
                "this session's pane token doesn't match"
            );
        }
        assert_eq!(
            refused(split_with("right")),
            "no Gentle Shell Desktop is showing this session"
        );
        attached(&server, cli_number, "s1", false, Instant::now());
        assert_eq!(
            refused(split_with("right")),
            "no Gentle Shell Desktop is showing this session"
        );
        assert!(server.panes.lock().unwrap().is_empty());
        drop(cli);
        task.join().unwrap();
        process.shutdown(STOP_GRACE);
    }

    /// An app that doesn't answer in time: the command hears so, the wait
    /// is dropped, and the app's late answer is refused.
    #[cfg(unix)]
    #[test]
    fn a_pane_split_nobody_answers_in_time_times_out() {
        let mut server = test_server("pane-timeout", None);
        Arc::get_mut(&mut server).unwrap().pane_wait = |_| Duration::from_millis(100);
        let process = quiet_session(&server, "s1", "tok");
        let (app, app_number, app_task) = joined(&server, Via::Local);
        let (cli, _, cli_task) = joined(&server, Via::Local);
        attached(&server, app_number, "s1", true, Instant::now());
        cli.send(&split_with("tok")).unwrap();
        let request = plain::first_message(&app, HELLO_DEADLINE).unwrap();
        assert_eq!(request["type"], "pane_request", "{request}");
        assert_eq!(
            plain::first_message(&cli, HELLO_DEADLINE).unwrap(),
            json!({"type": "error", "id": "cli",
                "message": "the app didn't answer within 10 seconds"})
        );
        assert!(server.panes.lock().unwrap().is_empty());
        app.send(&wire::pane_result(
            request["id"].as_str().unwrap(),
            &Ok(json!({"pane": "p2", "direction": "right"})),
        ))
        .unwrap();
        assert_eq!(
            plain::first_message(&app, HELLO_DEADLINE).unwrap()["message"],
            "there is no such pane request"
        );
        for (connection, task) in [(app, app_task), (cli, cli_task)] {
            drop(connection);
            task.join().unwrap();
        }
        process.shutdown(STOP_GRACE);
    }

    /// The app attached with `panes` that used the session last is asked;
    /// only it may answer, and the command hears its answer, or that it
    /// left. Someone let in only by `--tailnet-allow-identified` is never
    /// asked.
    #[cfg(unix)]
    #[test]
    fn a_pane_split_goes_to_the_app_that_used_the_session_last() {
        let opened = json!({"pane": "p2", "direction": "right"});
        let server = test_server("pane-route", None);
        let process = quiet_session(&server, "s1", "tok");
        let (older, older_number, older_task) = joined(&server, Via::Local);
        let (latest, latest_number, latest_task) = joined(&server, Via::Local);
        let (stranger, stranger_number, stranger_task) =
            joined(&server, Via::Tailnet { owner: false });
        let (cli, _, cli_task) = joined(&server, Via::Local);
        let now = Instant::now();
        attached(&server, older_number, "s1", true, now);
        attached(
            &server,
            latest_number,
            "s1",
            true,
            now + Duration::from_secs(1),
        );
        attached(
            &server,
            stranger_number,
            "s1",
            true,
            now + Duration::from_secs(2),
        );
        let asked = || {
            cli.send(&split_with("tok")).unwrap();
            let request = plain::first_message(&latest, HELLO_DEADLINE).unwrap();
            assert_eq!(request["type"], "pane_request", "{request}");
            assert_eq!(request["session"], "s1");
            assert_eq!(
                request["op"],
                json!({"op": "split", "kind": "terminal", "cwd": "/w"})
            );
            request["id"].as_str().unwrap().to_string()
        };

        let id = asked();
        older
            .send(&wire::pane_result(&id, &Ok(opened.clone())))
            .unwrap();
        assert_eq!(
            plain::first_message(&older, HELLO_DEADLINE).unwrap()["message"],
            "there is no such pane request"
        );
        latest
            .send(&wire::pane_result(&id, &Ok(opened.clone())))
            .unwrap();
        assert_eq!(
            plain::first_message(&cli, HELLO_DEADLINE).unwrap(),
            wire::pane_done("cli", &opened)
        );
        // Answered once.
        latest
            .send(&wire::pane_result(&id, &Ok(opened.clone())))
            .unwrap();
        assert_eq!(
            plain::first_message(&latest, HELLO_DEADLINE).unwrap()["message"],
            "there is no such pane request"
        );

        let id = asked();
        latest
            .send(&wire::pane_result(&id, &Err("no room".into())))
            .unwrap();
        assert_eq!(
            plain::first_message(&cli, HELLO_DEADLINE).unwrap(),
            json!({"type": "error", "id": "cli", "message": "no room"})
        );

        asked();
        drop(latest);
        latest_task.join().unwrap();
        assert_eq!(
            plain::first_message(&cli, HELLO_DEADLINE).unwrap(),
            json!({"type": "error", "id": "cli",
                "message": "the app showing this session went away"})
        );
        assert!(server.panes.lock().unwrap().is_empty());
        assert!(
            plain::first_message(&stranger, Duration::from_millis(100)).is_none(),
            "never asked"
        );
        for (connection, task) in [
            (older, older_task),
            (stranger, stranger_task),
            (cli, cli_task),
        ] {
            drop(connection);
            task.join().unwrap();
        }
        process.shutdown(STOP_GRACE);
    }

    /// Every op goes as a split does, to the app that used the session
    /// last, and the command gets the app's answer as it sent it.
    #[cfg(unix)]
    #[test]
    fn every_pane_op_goes_to_the_app_and_back_as_it_answered() {
        let server = test_server("pane-ops", None);
        let process = quiet_session(&server, "s1", "tok");
        let (app, app_number, app_task) = joined(&server, Via::Local);
        let (cli, _, cli_task) = joined(&server, Via::Local);
        attached(&server, app_number, "s1", true, Instant::now());
        let read = PaneOp::Read {
            pane: "p3".into(),
            lines: 20,
        };
        cli.send(&wire::pane("cli", "s1", "tok", &read)).unwrap();
        let request = plain::first_message(&app, HELLO_DEADLINE).unwrap();
        assert_eq!(
            (&request["type"], &request["session"], &request["op"]),
            (
                &json!("pane_request"),
                &json!("s1"),
                &json!({"op": "read", "pane": "p3", "lines": 20})
            )
        );
        let ok = json!({"text": "$ ls\nsrc\n", "extra": [1]});
        app.send(&wire::pane_result(
            request["id"].as_str().unwrap(),
            &Ok(ok.clone()),
        ))
        .unwrap();
        assert_eq!(
            plain::first_message(&cli, HELLO_DEADLINE).unwrap(),
            wire::pane_done("cli", &ok)
        );
        assert!(server.panes.lock().unwrap().is_empty());
        for (connection, task) in [(app, app_task), (cli, cli_task)] {
            drop(connection);
            task.join().unwrap();
        }
        process.shutdown(STOP_GRACE);
    }

    /// A `pane_result` the server can't read, from the client asked, ends
    /// the request at once with why; from any other client it ends nothing.
    /// Either sender hears its message was refused.
    #[cfg(unix)]
    #[test]
    fn an_unreadable_pane_result_ends_the_request_at_once() {
        let server = test_server("pane-unreadable", None);
        let process = quiet_session(&server, "s1", "tok");
        let (app, app_number, app_task) = joined(&server, Via::Local);
        let (other, _, other_task) = joined(&server, Via::Local);
        let (cli, _, cli_task) = joined(&server, Via::Local);
        attached(&server, app_number, "s1", true, Instant::now());
        let read = PaneOp::Read {
            pane: "p3".into(),
            lines: 20,
        };
        cli.send(&wire::pane("cli", "s1", "tok", &read)).unwrap();
        let request = plain::first_message(&app, HELLO_DEADLINE).unwrap();
        let id = request["id"].as_str().unwrap();
        // The old split answer's shape.
        let unreadable = json!({"type": "pane_result", "id": id, "direction": "right"});

        other.send(&unreadable).unwrap();
        assert_eq!(
            plain::first_message(&other, HELLO_DEADLINE).unwrap()["type"],
            "error"
        );
        // Refused before the reply went out: the request still waits.
        assert!(server.panes.lock().unwrap().contains_key(id));

        app.send(&unreadable).unwrap();
        assert_eq!(
            plain::first_message(&app, HELLO_DEADLINE).unwrap()["type"],
            "error"
        );
        assert_eq!(
            plain::first_message(&cli, Duration::from_secs(2)).unwrap(),
            json!({"type": "error", "id": "cli", "message":
                "the app sent an answer this server can't read (update Gentle Shell Desktop)"})
        );
        assert!(server.panes.lock().unwrap().is_empty());
        for (connection, task) in [(app, app_task), (other, other_task), (cli, cli_task)] {
            drop(connection);
            task.join().unwrap();
        }
        process.shutdown(STOP_GRACE);
    }

    /// A `wait` is waited for by its own timeout (and a margin), not the
    /// others' ten seconds; it says so when nobody answers.
    #[cfg(unix)]
    #[test]
    fn a_pane_wait_has_its_own_timeout() {
        let mut server = test_server("pane-wait", None);
        Arc::get_mut(&mut server).unwrap().pane_wait = |op| match op {
            PaneOp::Wait { .. } => Duration::from_millis(100),
            other => wire::pane_wait(other),
        };
        let process = quiet_session(&server, "s1", "tok");
        let (app, app_number, app_task) = joined(&server, Via::Local);
        let (cli, _, cli_task) = joined(&server, Via::Local);
        attached(&server, app_number, "s1", true, Instant::now());
        let wait = PaneOp::Wait {
            pane: "p3".into(),
            text: "ready".into(),
            timeout_secs: 30,
        };
        cli.send(&wire::pane("cli", "s1", "tok", &wait)).unwrap();
        assert_eq!(
            plain::first_message(&app, HELLO_DEADLINE).unwrap()["op"]["op"],
            "wait"
        );
        assert_eq!(
            plain::first_message(&cli, Duration::from_secs(5)).unwrap(),
            json!({"type": "error", "id": "cli",
                "message": "the app didn't answer within 35 seconds"})
        );
        assert!(server.panes.lock().unwrap().is_empty());
        for (connection, task) in [(app, app_task), (cli, cli_task)] {
            drop(connection);
            task.join().unwrap();
        }
        process.shutdown(STOP_GRACE);
    }

    #[cfg(unix)]
    #[test]
    fn private_bot_activation_is_for_the_machine_owner() {
        let server = test_server("activation-via", None);
        let daily = json!({"type":"bot_activation_daily_set", "id":"daily",
            "botId":"1234567890abcdef", "daily":null});
        let event = json!({"type":"bot_activation_event", "id":"event", "botId":"1234567890abcdef",
            "workKey":"notes", "occurrenceId":"revision-3", "text":"Review the notes."});
        let read = json!({"type":"bot_activation_daily_get", "id":"read",
            "botId":"1234567890abcdef"});
        for (via, refusal) in [
            (Via::Paired, "a paired device may not"),
            (
                Via::Tailnet { owner: false },
                "only this machine's owner may",
            ),
        ] {
            let (client, hello, task) = join(&server, via);
            assert!(hello.get("botActivations").is_none());
            for (request, action) in [
                (&daily, "configure private bot activations"),
                (&event, "admit a private bot activation event"),
                (&read, "read private bot activations"),
            ] {
                client.send(request).unwrap();
                assert_eq!(
                    plain::first_message(&client, HELLO_DEADLINE).unwrap(),
                    json!({"type":"error", "id":request["id"], "message":format!("{refusal} {action}")})
                );
            }
            client.send(&json!({"type":"list"})).unwrap();
            assert_eq!(
                plain::first_message(&client, HELLO_DEADLINE).unwrap(),
                json!({"type":"sessions", "sessions":[]})
            );
            drop(client);
            task.join().unwrap();
        }
        let (client, hello, task) = join(&server, Via::Tailnet { owner: true });
        assert_eq!(hello["botActivations"], true);
        drop(client);
        task.join().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn private_bots_and_assignments_are_for_the_owner_not_every_session_client() {
        let server = test_server("bots-via", None);
        let list = json!({"type": "bot_list", "id": "list"});
        let create = json!({"type": "bot_create", "id": "create", "bot": {
            "name": "Notes", "instructions": "Summarize notes.",
            "cwd": std::env::temp_dir(),
        }});
        let assignment_list = json!({"type": "bot_assignment_list", "id": "history",
            "botId": "1234567890abcdef"});
        let submit = json!({"type": "bot_assignment_submit", "id": "submit",
            "botId": "1234567890abcdef", "submissionId": "manual-1", "text": "Summarize notes."});
        let start = json!({"type": "bot_assignment_start", "id": "start",
            "botId": "1234567890abcdef", "assignmentId": "abcdef1234567890"});
        let status = json!({"type": "bot_assignment_status", "id": "status",
            "botId": "1234567890abcdef", "assignmentId": "abcdef1234567890"});
        let delete = json!({"type": "bot_delete", "id": "delete", "botId": "1234567890abcdef"});
        for (via, refusal) in [
            (Via::Paired, "a paired device may not"),
            (
                Via::Tailnet { owner: false },
                "only this machine's owner may",
            ),
        ] {
            let (client, hello, task) = join(&server, via);
            for (request, action) in [
                (&list, "list private bots"),
                (&create, "create a private bot"),
                (&assignment_list, "list private bot assignments"),
                (&submit, "submit a private bot assignment"),
                (&start, "start a private bot assignment"),
                (&status, "read a private bot assignment run"),
                (&delete, "delete a private bot"),
            ] {
                client.send(request).unwrap();
                assert_eq!(
                    plain::first_message(&client, HELLO_DEADLINE).unwrap(),
                    json!({"type": "error", "id": request["id"],
                        "message": format!("{refusal} {action}")}),
                    "{via:?}"
                );
            }
            assert!(hello.get("botDefinitions").is_none());
            assert!(hello.get("botAssignments").is_none());
            assert!(hello.get("botDelete").is_none());
            assert!(!wire::supports_bot_assignment_runs(&hello));
            client.send(&json!({"type": "list"})).unwrap();
            assert_eq!(
                plain::first_message(&client, HELLO_DEADLINE).unwrap(),
                json!({"type": "sessions", "sessions": []})
            );
            drop(client);
            task.join().unwrap();
        }

        for via in [Via::Local, Via::Tailnet { owner: true }] {
            let (client, hello, task) = join(&server, via);
            client.send(&list).unwrap();
            assert_eq!(
                plain::first_message(&client, HELLO_DEADLINE).unwrap(),
                json!({"type": "bots", "id": "list", "bots": []})
            );
            assert_eq!(hello["botDefinitions"], true, "{via:?}");
            assert_eq!(hello["botAssignments"], true, "{via:?}");
            assert_eq!(hello["botDelete"], true, "{via:?}");
            assert!(wire::supports_bot_assignment_runs(&hello));
            drop(client);
            task.join().unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn private_bot_replies_are_for_the_owner_not_every_session_client() {
        let server = test_server("replies-via", None);
        server.paths.create().unwrap();
        struct Cleanup<'a>(&'a std::path::Path);
        impl Drop for Cleanup<'_> {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(self.0);
            }
        }
        let _cleanup = Cleanup(&server.paths.dir);
        let (owner, hello, owner_task) = join(&server, Via::Tailnet { owner: true });
        let send = |client: &Connection, request: &Value| {
            client.send(request).unwrap();
            plain::first_message(client, HELLO_DEADLINE).unwrap()
        };
        let bot = send(
            &owner,
            &json!({"type": "bot_create", "id": "bot", "bot": {
                "name": "Notes", "instructions": "Summarize notes.", "cwd": server.paths.dir,
            }}),
        );
        let bot = &bot["bot"]["id"];
        let assignment = send(
            &owner,
            &json!({"type": "bot_assignment_submit", "id": "submit",
            "botId": bot, "submissionId": "manual-1", "text": "Summarize notes."}),
        );
        let assignment_id = &assignment["assignment"]["id"];
        assert!(assignment_id.is_string(), "{assignment}");
        let list = json!({"type": "bot_assignment_reply_list", "id": "replies",
            "botId": bot, "assignmentId": assignment_id});
        let append = json!({"type": "bot_assignment_reply_append", "id": "append",
            "botId": bot, "assignmentId": assignment_id, "replyId": "continue", "text": "More notes."});

        for (via, refusal) in [
            (Via::Paired, "a paired device may not"),
            (
                Via::Tailnet { owner: false },
                "only this machine's owner may",
            ),
        ] {
            let (client, hello, task) = join(&server, via);
            for (request, action) in [
                (&list, "list private bot assignment replies"),
                (&append, "append a private bot assignment reply"),
            ] {
                assert_eq!(
                    send(&client, request),
                    json!({"type": "error", "id": request["id"],
                        "message": format!("{refusal} {action}")}),
                    "{via:?}"
                );
            }
            assert!(hello.get("botAssignmentReplies").is_none());
            drop(client);
            task.join().unwrap();

            assert_eq!(
                send(&owner, &list),
                json!({"type": "bot_assignment_replies", "id": "replies",
                "botId": bot, "assignmentId": assignment_id, "replies": []})
            );
            assert_eq!(
                send(
                    &owner,
                    &json!({"type": "bot_assignment_list", "id": "history", "botId": bot})
                ),
                json!({"type": "bot_assignments", "id": "history", "botId": bot,
                    "assignments": [assignment["assignment"]], "runs": {assignment_id.as_str().unwrap():
                    {"state": "queued", "sessionId": null, "sessionAvailable": false}}})
            );
        }
        assert_eq!(hello["botAssignmentReplies"], true);
        let reply = json!({"botId": bot, "assignmentId": assignment_id,
            "replyId": "continue", "text": "More notes."});
        assert_eq!(
            send(&owner, &append),
            json!({"type": "bot_assignment_reply_appended", "id": "append", "reply": reply})
        );
        assert_eq!(
            send(&owner, &list),
            json!({"type": "bot_assignment_replies", "id": "replies",
            "botId": bot, "assignmentId": assignment_id, "replies": [reply]})
        );
        drop(owner);
        owner_task.join().unwrap();
    }

    /// Every terminal request, for a terminal nobody has.
    #[cfg(unix)]
    fn terminal_requests() -> [Value; 6] {
        [
            json!({"type":"terminal_list", "id":"list"}),
            json!({"type":"terminal_open", "id":"open", "cwd":"/", "rows":24, "cols":80}),
            json!({"type":"terminal_attach", "id":"attach", "terminal":"missing"}),
            json!({"type":"terminal_input", "id":"input", "terminal":"missing", "data":"Cg=="}),
            json!({"type":"terminal_resize", "id":"resize", "terminal":"missing", "rows":30, "cols":90}),
            json!({"type":"terminal_close", "id":"close", "terminal":"missing"}),
        ]
    }

    /// Terminals are for whoever may run a program here (`exec`): this
    /// machine's programs, a paired device, the owner over the tailnet;
    /// someone let in only by `--tailnet-allow-identified` is refused as
    /// `exec` refuses them. Every client's `hello` says the server has them.
    #[cfg(unix)]
    #[test]
    fn terminal_sessions_are_for_whoever_may_run_a_program_here() {
        let server = test_server(
            "terminal-via",
            Some(crate::terminal::Terminals::start().unwrap()),
        );

        {
            let (client, hello, task) = join(&server, Via::Tailnet { owner: false });
            assert_eq!(hello["terminalSessions"], true, "as `exec`: {hello}");
            for message in terminal_requests() {
                client.send(&message).unwrap();
                assert_eq!(
                    plain::first_message(&client, HELLO_DEADLINE).unwrap(),
                    json!({"type":"error", "id":message["id"], "message":NOT_OWNER_EXEC})
                );
            }
            drop(client);
            task.join().unwrap();
        }

        for via in [Via::Local, Via::Paired, Via::Tailnet { owner: true }] {
            let (owner, hello, task) = join(&server, via);
            assert_eq!(hello["terminalSessions"], true);
            owner
                .send(&json!({"type":"terminal_list", "id":"list"}))
                .unwrap();
            assert_eq!(
                plain::first_message(&owner, HELLO_DEADLINE).unwrap(),
                json!({"type":"terminals", "id":"list", "terminals":[]}),
                "{via:?}"
            );
            drop(owner);
            task.join().unwrap();
        }
    }

    /// Reading this machine's Engram is for whoever may run a program here:
    /// someone let in only by `--tailnet-allow-identified` is refused before
    /// anything is read. Every client's `hello` says the server reads it.
    #[cfg(unix)]
    #[test]
    fn engram_reads_are_for_whoever_may_run_a_program_here() {
        let server = test_server("engram-via", None);
        let (client, hello, task) = join(&server, Via::Tailnet { owner: false });
        assert_eq!(hello["engram"], true, "{hello}");
        let read = json!({"type":"engram", "id":"m1", "read":{"kind":"recent", "limit":5}});
        client.send(&read).unwrap();
        assert_eq!(
            plain::first_message(&client, HELLO_DEADLINE).unwrap(),
            json!({"type":"error", "id":"m1",
                "message":"only this machine's owner may read its memory"})
        );
        drop(client);
        task.join().unwrap();
    }

    /// Reading this machine's files is for whoever may run a program here:
    /// someone let in only by `--tailnet-allow-identified` is refused before
    /// anything is read. Every client's `hello` says the server reads them.
    #[cfg(unix)]
    #[test]
    fn file_reads_are_for_whoever_may_run_a_program_here() {
        let server = test_server("files-via", None);
        let (client, hello, task) = join(&server, Via::Tailnet { owner: false });
        assert_eq!(hello["files"], true, "{hello}");
        for read in [
            wire::fs_list("l1", "/", true),
            wire::fs_read("r1", "/etc/hosts", 10),
        ] {
            client.send(&read).unwrap();
            assert_eq!(
                plain::first_message(&client, HELLO_DEADLINE).unwrap(),
                json!({"type":"error", "id":read["id"],
                    "message":"only this machine's owner may read its files"})
            );
        }
        drop(client);
        task.join().unwrap();
        for via in [Via::Local, Via::Paired, Via::Tailnet { owner: true }] {
            let (owner, _, task) = join(&server, via);
            owner.send(&wire::fs_read("r1", "/", 10)).unwrap();
            let answer = plain::first_message(&owner, HELLO_DEADLINE).unwrap();
            assert_eq!(
                (&answer["type"], &answer["id"]),
                (&json!("error"), &json!("r1")),
                "{via:?}: a folder isn't read, but it was asked: {answer}"
            );
            assert_ne!(
                answer["message"],
                "only this machine's owner may read its files"
            );
            drop(owner);
            task.join().unwrap();
        }
    }

    /// Signing in to providers on this machine is for whoever may run a
    /// program here: someone let in only by `--tailnet-allow-identified` is
    /// refused every sign-in message before any helper starts. Every
    /// client's `hello` says the server signs in.
    #[cfg(unix)]
    #[test]
    fn sign_ins_are_for_whoever_may_run_a_program_here() {
        let server = test_server("login-via", None);
        let requests = [
            wire::login_open("s1"),
            wire::login_input("s1", &pi_rpc::LoginRequest::List),
            wire::login_close("s1"),
        ];
        let (client, hello, task) = join(&server, Via::Tailnet { owner: false });
        assert_eq!(hello["login"], true, "{hello}");
        for message in &requests {
            client.send(message).unwrap();
            assert_eq!(
                plain::first_message(&client, HELLO_DEADLINE).unwrap(),
                json!({"type":"error", "id":"s1",
                    "message":"only this machine's owner may sign in to its providers"})
            );
        }
        drop(client);
        task.join().unwrap();
        // The owner is past the gate: no helper is open by that name.
        for via in [Via::Local, Via::Paired, Via::Tailnet { owner: true }] {
            let (owner, hello, task) = join(&server, via);
            assert_eq!(hello["login"], true, "{via:?}");
            for message in &requests[1..] {
                owner.send(message).unwrap();
                assert_eq!(
                    plain::first_message(&owner, HELLO_DEADLINE).unwrap(),
                    json!({"type":"error", "id":"s1", "message":"there is no such sign-in helper"}),
                    "{via:?}"
                );
            }
            drop(owner);
            task.join().unwrap();
        }
    }

    /// A Unix server whose terminals couldn't start serves without them:
    /// its `hello` doesn't say it has them, and every terminal request is
    /// refused as on Windows.
    #[cfg(unix)]
    #[test]
    fn a_server_whose_terminals_could_not_start_serves_without_them() {
        assert!(hello(false).get("terminalSessions").is_none());
        let server = test_server("terminal-none", None);
        let (client, hello, task) = join(&server, Via::Local);
        assert!(hello.get("terminalSessions").is_none(), "{hello}");
        assert_eq!(hello["exec"], true, "{hello}");
        for message in terminal_requests() {
            client.send(&message).unwrap();
            assert_eq!(
                plain::first_message(&client, HELLO_DEADLINE).unwrap(),
                json!({"type":"error", "id":message["id"], "message":"terminal sessions are unavailable"})
            );
        }
        drop(client);
        task.join().unwrap();
    }

    #[test]
    fn tailnet_options_parse_and_give_back_the_same_arguments() {
        let args = |list: &[&str]| list.iter().map(|arg| arg.to_string()).collect::<Vec<_>>();
        assert_eq!(Options::parse(&[]).unwrap(), Options::default());
        let default = Options::parse(&args(&["--tailnet"])).unwrap();
        assert_eq!(default.tailnet, Some(pi_rpc::remote::tailnet::DEFAULT_PORT));
        let open =
            Options::parse(&args(&["--tailnet-allow-identified", "--tailnet=7297"])).unwrap();
        assert_eq!(Options::parse(&open.args()).unwrap(), open);
        assert_eq!(
            Options::parse(&args(&["--web"])).unwrap().web,
            Some(web::DEFAULT_PORT)
        );
        let phone = Options::parse(&args(&["--web-local", "--web=8080", "--tailnet"])).unwrap();
        assert_eq!((phone.web, phone.web_local), (Some(8080), true));
        assert_eq!(Options::parse(&phone.args()).unwrap(), phone);
        for wrong in [
            &["--web=0"][..],
            &["--tailnet=0"],
            &["--tailnet=x"],
            &["--tailnet-allow-identified"],
            &["--listen"],
        ] {
            assert!(Options::parse(&args(wrong)).is_err(), "{wrong:?}");
        }
    }
}
