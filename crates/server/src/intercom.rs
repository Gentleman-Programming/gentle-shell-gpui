//! This machine's half of the switch that lets its agents and another
//! machine's write to each other (`pi_rpc::remote::intercom`). The server owns
//! it because the sessions live here, with or without an app: it runs Gentle
//! Shell's `intercom serve` on this machine's tailnet address while a link
//! needs it, keeps which machines are on, and makes its sessions reachable.
//! The links themselves (credentials, peers, trust) are Gentle Shell's.
//!
//! `<server state>/intercom.json` (owner only) keeps the port and, for each
//! machine, its address, its name in the intercom and whether it is on: never
//! a credential. One that can't be read is off.
//!
//! Locks: `work` first, held for a whole change; `inner` only for a moment,
//! and never while asking the server about its clients or sessions.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use gentle_core::intercom::{self as names, Failure};
use pi_rpc::PiProcess;
use pi_rpc::remote::intercom::{self as wire, Ask, Link, LinkState, Token};
use pi_rpc::remote::relay;
use serde_json::{Value, json};

use crate::host::Server;
use crate::tailnet::Tailscale;

/// Next to the ports the server itself uses.
const DEFAULT_PORT: u16 = 47473;
/// How long one `gentle-shell intercom` command may take, its start included.
const COMMAND_DEADLINE: Duration = Duration::from_secs(30);
/// How long an agent may take to answer, its start included.
const AGENT_DEADLINE: Duration = Duration::from_secs(30);
/// Between two tries to bring its intercom back; then it says it can't.
const TRIES: [Duration; 4] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
];
/// One that ran this long starts its tries again.
const STEADY: Duration = Duration::from_secs(600);
/// Between two looks for the tailnet while this machine isn't on it.
const TAILNET_WAIT: Duration = Duration::from_secs(30);
/// Between two tries for the sessions that didn't answer, and how many.
const AGENT_WAIT: Duration = Duration::from_secs(5);
const AGENT_TRIES: usize = 6;
const STOP_GRACE: Duration = Duration::from_secs(3);
/// How many names a session tries when others have them.
const ALIAS_TRIES: usize = 5;
/// What `session_intercom` refuses with: the alias is another session's, or
/// the session has another alias; and no intercom runs.
const REFUSED: &str = "session_intercom_refused";
const NO_DAEMON: &str = "intercom_daemon_unavailable";

/// Why a step failed: the code the app shows, and the detail.
type Failed = (Failure, String);

/// A session with its agent awake, as the server lists it.
pub(crate) struct Hosted {
    pub id: String,
    pub generation: u64,
    pub title: String,
    pub process: Arc<PiProcess>,
}

pub(crate) struct Intercom {
    file: PathBuf,
    work: Mutex<()>,
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    machines: Vec<Machine>,
    port: u16,
    unreadable: bool,
    address: Option<IpAddr>,
    name: String,
    tailnet: Option<String>,
    daemon: Daemon,
    /// Numbers its daemons, so the end of one isn't taken for another's.
    served: u64,
    /// Tries to bring it back since it last ran for a while.
    tries: usize,
    reviving: bool,
    failed: Option<Failure>,
    /// The clients that asked for it to run and made no link yet.
    starters: HashSet<u64>,
    reached: HashMap<String, Reached>,
    settling: bool,
    settle_again: bool,
}

/// One machine this one is linked to.
#[derive(Clone)]
struct Machine {
    address: IpAddr,
    /// Its name in this machine's intercom.
    name: String,
    on: bool,
    /// The client making the link; its leaving undoes it.
    client: Option<u64>,
    /// It got a credential here, and gave one.
    invited: bool,
    accepted: bool,
}

#[derive(Default)]
enum Daemon {
    #[default]
    Off,
    /// Started here: told to stop, it says when it did.
    Ours {
        number: u64,
        stop: Arc<AtomicBool>,
        stopped: mpsc::Receiver<()>,
    },
    /// A person started it for the same home: used, never stopped.
    ByHand,
}

/// What was found or done about a session's agent.
#[derive(Clone)]
struct Reached {
    generation: u64,
    title: String,
    is: Reach,
    /// Its conversation may have changed, which ends it: asked again.
    again: bool,
}

#[derive(Clone, PartialEq)]
enum Reach {
    /// Made reachable here, under this alias.
    Here(String),
    /// Already reachable: a person did it, and it stays as it is.
    ByHand,
    /// Its Gentle Shell doesn't know how.
    Old,
}

impl Intercom {
    pub(crate) fn load(dir: &Path) -> Self {
        let file = dir.join("intercom.json");
        let (saved, unreadable) = match std::fs::read_to_string(&file) {
            Ok(text) => match parse(&text) {
                Some(saved) => (saved, false),
                None => (Default::default(), true),
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Default::default(),
            Err(_) => (Default::default(), true),
        };
        let (port, machines) = saved;
        Self {
            file,
            work: Mutex::default(),
            inner: Mutex::new(Inner {
                port: if port == 0 { DEFAULT_PORT } else { port },
                machines,
                unreadable,
                ..Inner::default()
            }),
        }
    }

    fn save(&self) -> Result<(), Failed> {
        let text = {
            let inner = self.inner.lock().unwrap();
            let machines: Vec<Value> = inner
                .machines
                .iter()
                .map(|m| json!({"address": m.address, "name": m.name, "on": m.on}))
                .collect();
            json!({"port": inner.port, "machines": machines}).to_string()
        };
        crate::saved::write_private(&self.file, &text)
            .map_err(|error| (Failure::Broken, format!("could not save it: {error:#}")))
    }

    fn state(&self) -> wire::State {
        let inner = self.inner.lock().unwrap();
        wire::State {
            address: inner.address,
            port: inner.port,
            name: inner.name.clone(),
            tailnet: inner.tailnet.clone(),
            receives: !cfg!(windows),
            by_hand: matches!(inner.daemon, Daemon::ByHand),
            links: inner
                .machines
                .iter()
                .map(|machine| Link {
                    address: machine.address,
                    state: if machine.on {
                        LinkState::On
                    } else {
                        LinkState::Unfinished
                    },
                })
                .collect(),
            failed: inner.failed.map(|failure| failure.code().to_string()),
            unreadable: inner.unreadable,
            old_sessions: inner
                .reached
                .values()
                .filter(|reached| reached.is == Reach::Old)
                .count(),
        }
    }

    /// Learn this machine's tailnet address and name.
    fn locate(&self) -> Result<IpAddr, Failed> {
        let status = Tailscale::find().and_then(|tailscale| tailscale.status());
        let mut inner = self.inner.lock().unwrap();
        inner.address = None;
        let status = status.map_err(|error| (Failure::NoTailnet, format!("{error:#}")))?;
        let address = status.addresses[0];
        inner.address = Some(address);
        inner.name = status
            .machine()
            .map_or_else(|| address.to_string(), str::to_string);
        inner.tailnet = status
            .name
            .as_deref()
            .and_then(|name| name.split_once('.'))
            .map(|(_, tailnet)| tailnet.to_string());
        Ok(address)
    }

    /// Stop the one started here, with the server.
    pub(crate) fn close(&self) {
        let daemon = std::mem::take(&mut self.inner.lock().unwrap().daemon);
        if let Daemon::Ours { stop, stopped, .. } = daemon {
            stop.store(true, Ordering::SeqCst);
            let _ = stopped.recv_timeout(STOP_GRACE * 2);
        }
    }

    /// Session `id` may be in another conversation: its agent is asked again.
    pub(crate) fn look_again(&self, id: &str) {
        if let Some(reached) = self.inner.lock().unwrap().reached.get_mut(id) {
            reached.again = true;
        }
    }
}

/// The port and machines saved in `text`; `None` unless all of it is right.
/// Machines whose link was unfinished come back so.
fn parse(text: &str) -> Option<(u16, Vec<Machine>)> {
    let saved: Value = serde_json::from_str(text).ok()?;
    let machines = saved["machines"]
        .as_array()?
        .iter()
        .map(|machine| {
            Some(Machine {
                address: machine["address"].as_str()?.parse().ok()?,
                name: machine["name"]
                    .as_str()
                    .filter(|name| names::linked_here(name))?
                    .to_string(),
                on: machine["on"].as_bool()?,
                client: None,
                invited: false,
                accepted: false,
            })
        })
        .collect::<Option<_>>()?;
    Some((u16::try_from(saved["port"].as_u64()?).ok()?, machines))
}

/// Bring back what was on when the server last stopped, and undo what was
/// halfway.
pub(crate) fn resume(server: &Arc<Server>) {
    let (halfway, unreadable, on) = {
        let inner = server.intercom.inner.lock().unwrap();
        let halfway: Vec<IpAddr> = inner
            .machines
            .iter()
            .filter(|machine| !machine.on)
            .map(|machine| machine.address)
            .collect();
        let on = inner.machines.iter().any(|machine| machine.on);
        (halfway, inner.unreadable, on)
    };
    if halfway.is_empty() && !unreadable && !on {
        return;
    }
    apart("intercom-resume", server, move |server| {
        for address in halfway {
            log("undo a link left halfway", undo(&server, address));
        }
        if unreadable {
            eprintln!("intercom: its saved links could not be read; all are off");
            log("undo the links it can't tell", forget_all(&server));
        }
        if on {
            revive(&server);
        }
    });
}

/// Client `number` left: what it began and didn't finish is undone.
pub(crate) fn left(server: &Arc<Server>, number: u64) {
    let halfway: Vec<IpAddr> = {
        let mut inner = server.intercom.inner.lock().unwrap();
        let started = inner.starters.remove(&number);
        let halfway: Vec<IpAddr> = inner
            .machines
            .iter()
            .filter(|machine| !machine.on && machine.client == Some(number))
            .map(|machine| machine.address)
            .collect();
        if !started && halfway.is_empty() {
            return;
        }
        halfway
    };
    if server.stopping() {
        return;
    }
    apart("intercom-left", server, move |server| {
        for address in halfway {
            log("undo a link left halfway", undo(&server, address));
        }
        let _work = server.intercom.work.lock().unwrap();
        rest(&server);
    });
}

/// Do what client `number` asked under `id`; the answer.
pub(crate) fn answer(server: &Arc<Server>, number: u64, id: &str, ask: Ask) -> Value {
    let mut told = json!({});
    let done = match ask {
        Ask::State => {
            // Without a tailnet it has no address, which the state says.
            let _ = server.intercom.locate();
            Ok(())
        }
        Ask::Start => start(server, number),
        Ask::Invite { address, name } => invite(server, number, address, &name).map(|invited| {
            told = invited;
        }),
        Ask::Accept {
            address,
            port,
            name,
            token,
            fingerprint,
        } => accept(
            server,
            number,
            SocketAddr::new(address, port),
            &name,
            &token,
            &fingerprint,
        ),
        Ask::Finish { address } => finish(server, number, address),
        Ask::Stop { address } => {
            server
                .intercom
                .inner
                .lock()
                .unwrap()
                .starters
                .remove(&number);
            undo(server, address)
        }
    };
    if let Err((failure, detail)) = done {
        return wire::failed(id, failure.code(), &detail);
    }
    let mut reply = server.intercom.state().message();
    reply["id"] = json!(id);
    for field in ["token", "fingerprint"] {
        if told[field].is_string() {
            reply[field] = told[field].take();
        }
    }
    reply
}

fn start(server: &Arc<Server>, number: u64) -> Result<(), Failed> {
    let _work = server.intercom.work.lock().unwrap();
    present(server, number)?;
    let usage = run(server, &["--help"], None)?;
    if !names::can_be_linked(&usage.stderr) {
        return Err((
            Failure::OldShell,
            "this machine's Gentle Shell can't be linked".into(),
        ));
    }
    {
        let mut inner = server.intercom.inner.lock().unwrap();
        inner.starters.insert(number);
        inner.tries = 0;
        // It may have ended since.
        if matches!(inner.daemon, Daemon::ByHand) {
            inner.daemon = Daemon::Off;
        }
    }
    serve(server)?;
    changed(server);
    settle(server);
    Ok(())
}

fn invite(server: &Arc<Server>, number: u64, address: IpAddr, name: &str) -> Result<Value, Failed> {
    let _work = server.intercom.work.lock().unwrap();
    present(server, number)?;
    let name = begin(server, number, address, name)?;
    let (own, port, me) = {
        let inner = server.intercom.inner.lock().unwrap();
        let own = inner
            .address
            .ok_or((Failure::NoTailnet, "no tailnet address".to_string()))?;
        (own, inner.port, names::machine_name(&inner.name))
    };
    let at = SocketAddr::new(own, port).to_string();
    let pair = [
        "pair",
        "--for",
        &name,
        "--name",
        &me,
        "--address",
        &at,
        "--replace",
        "--json",
    ];
    let mut paired = json_of(run(server, &pair, None)?)?;
    note(server, address, |machine| machine.invited = true);
    Ok(json!({"token": paired["token"].take(), "fingerprint": paired["fingerprint"].take()}))
}

fn accept(
    server: &Arc<Server>,
    number: u64,
    at: SocketAddr,
    name: &str,
    token: &Token,
    fingerprint: &str,
) -> Result<(), Failed> {
    let _work = server.intercom.work.lock().unwrap();
    present(server, number)?;
    let name = begin(server, number, at.ip(), name)?;
    let to = at.to_string();
    let link = [
        "link",
        &name,
        &to,
        "--token",
        "-",
        "--fingerprint",
        fingerprint,
        "--json",
    ];
    json_of(run(server, &link, Some(token))?)?;
    note(server, at.ip(), |machine| machine.accepted = true);
    let peers = json_of(run(server, &["peers", "--check", "--json"], None)?)?;
    let peer = peers["peers"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|peer| peer["name"] == json!(name))
        .ok_or((Failure::Broken, "the link was not kept".to_string()))?;
    if peer["reachable"] == true {
        return Ok(());
    }
    let reason = peer["reason"].as_str().unwrap_or("unreachable");
    Err((Failure::of_check(reason), format!("{to}: {reason}")))
}

fn finish(server: &Arc<Server>, number: u64, address: IpAddr) -> Result<(), Failed> {
    let _work = server.intercom.work.lock().unwrap();
    present(server, number)?;
    let machine = server
        .intercom
        .inner
        .lock()
        .unwrap()
        .machines
        .iter()
        .find(|machine| machine.address == address)
        .filter(|machine| machine.on || machine.client == Some(number))
        .filter(|machine| machine.on || machine.invited || machine.accepted)
        .cloned()
        .ok_or((
            Failure::Broken,
            "there is no such link to finish".to_string(),
        ))?;
    if machine.on {
        return Ok(());
    }
    let trusted = json_of(run(server, &["trust", &machine.name, "--json"], None)?)?;
    if (machine.invited && trusted["credential"].is_null())
        || (machine.accepted && trusted["peer"].is_null())
    {
        return Err((Failure::Broken, "half of the link is missing".into()));
    }
    note(server, address, |machine| machine.on = true);
    if let Err(failed) = server.intercom.save() {
        note(server, address, |machine| machine.on = false);
        return Err(failed);
    }
    {
        let mut inner = server.intercom.inner.lock().unwrap();
        inner.starters.remove(&number);
        inner.unreadable = false;
    }
    changed(server);
    settle(server);
    Ok(())
}

/// Undo the link with `address` here, whatever of it there is.
fn undo(server: &Arc<Server>, address: IpAddr) -> Result<(), Failed> {
    let _work = server.intercom.work.lock().unwrap();
    let machine = {
        let mut inner = server.intercom.inner.lock().unwrap();
        inner
            .machines
            .iter_mut()
            .find(|machine| machine.address == address)
            .map(|machine| {
                // Off from now, even if the rest of it fails or is cut short.
                machine.on = false;
                machine.client = None;
                machine.name.clone()
            })
    };
    if let Some(name) = machine {
        let saved = server.intercom.save();
        let forgotten = forget(server, &name);
        if forgotten.is_ok() {
            server
                .intercom
                .inner
                .lock()
                .unwrap()
                .machines
                .retain(|machine| machine.address != address);
        }
        rest(server);
        changed(server);
        forgotten?;
        saved?;
        server.intercom.save()?;
    } else {
        rest(server);
    }
    Ok(())
}

/// Take from this machine's Gentle Shell all it keeps of `name`, its trust
/// first, so its messages stop waking anyone at once.
fn forget(server: &Arc<Server>, name: &str) -> Result<(), Failed> {
    // Refused when there is nothing to lift, or more than one credential:
    // the rest takes them all.
    let _ = run(server, &["untrust", name, "--json"], None)?;
    let devices = json_of(run(server, &["devices", "--json"], None)?)?;
    let peers = json_of(run(server, &["peers", "--json"], None)?)?;
    let named = |list: &Value| -> Vec<Value> {
        list.as_array()
            .into_iter()
            .flatten()
            .filter(|kept| kept["name"] == json!(name))
            .cloned()
            .collect()
    };
    for device in named(&devices["devices"]) {
        let id = device["id"].as_str().unwrap_or_default();
        json_of(run(server, &["revoke", id, "--json"], None)?)?;
    }
    if !named(&peers["peers"]).is_empty() {
        json_of(run(server, &["unlink", name, "--json"], None)?)?;
    }
    Ok(())
}

/// Take every link a switch made, told by its name, when which were on can't
/// be read. Those a person made stay.
fn forget_all(server: &Arc<Server>) -> Result<(), Failed> {
    let _work = server.intercom.work.lock().unwrap();
    let devices = json_of(run(server, &["devices", "--json"], None)?)?;
    let peers = json_of(run(server, &["peers", "--json"], None)?)?;
    let known: HashSet<String> = {
        let inner = server.intercom.inner.lock().unwrap();
        inner.machines.iter().map(|m| m.name.clone()).collect()
    };
    let linked: HashSet<&str> = [&devices["devices"], &peers["peers"]]
        .into_iter()
        .filter_map(Value::as_array)
        .flatten()
        .filter_map(|kept| kept["name"].as_str())
        .filter(|name| names::linked_here(name) && !known.contains(*name))
        .collect();
    for name in linked {
        forget(server, name)?;
    }
    server.intercom.save()
}

/// Stop what no link needs: the sessions' reach in the background, since an
/// agent may take its time, and then the intercom. The caller holds `work`.
fn rest(server: &Arc<Server>) {
    let reached = {
        let inner = server.intercom.inner.lock().unwrap();
        !inner.reached.is_empty()
    };
    if reached {
        settle(server);
    } else {
        close_unneeded(server);
    }
}

/// Stop the intercom started here once no link is on or being made. The
/// caller holds `work`.
fn close_unneeded(server: &Arc<Server>) {
    {
        let mut inner = server.intercom.inner.lock().unwrap();
        let needed = |machine: &Machine| machine.on || machine.client.is_some();
        if !inner.starters.is_empty() || inner.machines.iter().any(needed) {
            return;
        }
        inner.failed = None;
    }
    server.intercom.close();
}

/// Note a link being made with `address`, saved before anything is given, so
/// it can always be undone; its name here.
fn begin(
    server: &Arc<Server>,
    number: u64,
    address: IpAddr,
    label: &str,
) -> Result<String, Failed> {
    let name = names::machine_name(label);
    {
        let mut inner = server.intercom.inner.lock().unwrap();
        // Another machine under that name was this one before: its links are
        // replaced by the new ones.
        inner
            .machines
            .retain(|machine| machine.name != name || machine.address == address);
        let known = inner
            .machines
            .iter_mut()
            .find(|machine| machine.address == address);
        match known {
            Some(machine) if machine.name != name => {
                return Err((Failure::Broken, "that machine changed its name".into()));
            }
            Some(machine) if !machine.on && machine.client == Some(number) => return Ok(name),
            Some(machine) if !machine.on && machine.client.is_some() => {
                return Err((Failure::Broken, "another app is changing it now".into()));
            }
            Some(machine) => {
                machine.on = false;
                machine.client = Some(number);
                (machine.invited, machine.accepted) = (false, false);
            }
            None => inner.machines.push(Machine {
                address,
                name: name.clone(),
                on: false,
                client: Some(number),
                invited: false,
                accepted: false,
            }),
        }
    }
    server.intercom.save()?;
    changed(server);
    Ok(name)
}

fn note(server: &Arc<Server>, address: IpAddr, change: impl FnOnce(&mut Machine)) {
    let mut inner = server.intercom.inner.lock().unwrap();
    if let Some(machine) = inner.machines.iter_mut().find(|m| m.address == address) {
        change(machine);
    }
}

/// Whether client `number` is still there: what it asked and can no longer
/// finish isn't begun.
fn present(server: &Arc<Server>, number: u64) -> Result<(), Failed> {
    if server.has_client(number) {
        Ok(())
    } else {
        Err((Failure::Broken, "who asked for it left".into()))
    }
}

/// Tell every client that may ask how its links stand now.
fn changed(server: &Arc<Server>) {
    server.tell_programs(&server.intercom.state().message());
}

/// Have an intercom running on this machine's tailnet address, and only
/// there. The caller holds `work`.
fn serve(server: &Arc<Server>) -> Result<(), Failed> {
    let address = server.intercom.locate()?;
    // Windows writes to the others and can't be written to.
    if cfg!(windows) {
        return Ok(());
    }
    let (port, linked) = {
        let inner = server.intercom.inner.lock().unwrap();
        if !matches!(inner.daemon, Daemon::Off) {
            return Ok(());
        }
        (inner.port, !inner.machines.is_empty())
    };
    let ran = match spawn(server, SocketAddr::new(address, port)) {
        // Nobody knows its port yet: any free one does.
        Err((Failure::PortTaken, _)) if !linked => spawn(server, SocketAddr::new(address, 0)),
        ran => ran,
    }?;
    let mut inner = server.intercom.inner.lock().unwrap();
    inner.failed = None;
    let Some((child, port)) = ran else {
        eprintln!("intercom: using the one already running");
        inner.daemon = Daemon::ByHand;
        return Ok(());
    };
    eprintln!("intercom: serving at {}", SocketAddr::new(address, port));
    inner.port = port;
    inner.served += 1;
    let number = inner.served;
    let stop = Arc::new(AtomicBool::new(false));
    let (say, stopped) = mpsc::channel();
    inner.daemon = Daemon::Ours {
        number,
        stop: stop.clone(),
        stopped,
    };
    drop(inner);
    apart("intercom", server, move |server| {
        watch(server, child, number, &stop, &say)
    });
    // The server may have closed its intercom while this one started.
    if server.stopping() {
        server.intercom.close();
    }
    Ok(())
}

/// Start `intercom serve` at `bind`: it and the port it took once it listens,
/// or `None` when one already runs.
fn spawn(server: &Arc<Server>, bind: SocketAddr) -> Result<Option<(Child, u16)>, Failed> {
    let broken = |why: String| (Failure::NotRunning, why);
    let mut command = intercom(server, &["serve", "--bind", &bind.to_string(), "--json"])?;
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let mut child = command
        .spawn()
        .map_err(|error| broken(format!("could not start it: {error}")))?;
    pi_rpc::contain(&child);
    let (mut out, err) = (child.stdout.take(), child.stderr.take());
    let (say, first) = mpsc::channel();
    let reading = std::thread::Builder::new()
        .name("intercom-out".into())
        .spawn(move || {
            let mut line = String::new();
            if let Some(out) = out.as_mut() {
                let _ = BufReader::new(out).read_line(&mut line);
            }
            let _ = say.send(line);
            // What it says while it runs goes to the server's log.
            let mut said = String::new();
            for line in err.into_iter().flat_map(|err| BufReader::new(err).lines()) {
                let Ok(line) = line else { break };
                eprintln!("intercom: {line}");
                if said.len() < 4096 {
                    said.push_str(&line);
                    said.push('\n');
                }
            }
            said
        });
    let line = first.recv_timeout(COMMAND_DEADLINE).unwrap_or_default();
    let port = serde_json::from_str::<Value>(&line)
        .ok()
        .and_then(|ready| u16::try_from(ready["port"].as_u64()?).ok());
    if let Some(port) = port {
        return Ok(Some((child, port)));
    }
    pi_rpc::stop_tree(&mut child, STOP_GRACE);
    let said = reading
        .ok()
        .and_then(|reading| reading.join().ok())
        .unwrap_or_default();
    if names::serves_already(&said) {
        return Ok(None);
    }
    Err((Failure::of_serve(&said), first_line(&said)))
}

/// Wait for the intercom `child` to be told to stop, or to end by itself,
/// which brings it back.
fn watch(
    server: Arc<Server>,
    mut child: Child,
    number: u64,
    stop: &AtomicBool,
    say: &mpsc::Sender<()>,
) {
    let since = Instant::now();
    while matches!(child.try_wait(), Ok(None)) {
        if stop.load(Ordering::SeqCst) {
            pi_rpc::stop_tree(&mut child, STOP_GRACE);
            let _ = say.send(());
            eprintln!("intercom: stopped");
            return;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    let _ = say.send(());
    if !lost(&server, Some(number)) {
        return;
    }
    if since.elapsed() >= STEADY {
        server.intercom.inner.lock().unwrap().tries = 0;
    }
    eprintln!("intercom: it ended by itself");
    revive(&server);
}

/// Its intercom ended, and with it every session's reach. Whether it was the
/// one it had: `number` of those started here, or else a person's.
fn lost(server: &Arc<Server>, number: Option<u64>) -> bool {
    let mut inner = server.intercom.inner.lock().unwrap();
    let had = match &inner.daemon {
        Daemon::Off => false,
        Daemon::Ours { number: had, .. } => Some(*had) == number,
        Daemon::ByHand => number.is_none(),
    };
    if had {
        inner.daemon = Daemon::Off;
        for reached in inner.reached.values_mut() {
            reached.again = true;
        }
    }
    had
}

/// Bring its intercom back while a link needs it: a few tries, then it says it
/// can't. It waits for the tailnet as long as it takes.
fn revive(server: &Arc<Server>) {
    if std::mem::replace(&mut server.intercom.inner.lock().unwrap().reviving, true) {
        return;
    }
    loop {
        let tried = {
            let _work = server.intercom.work.lock().unwrap();
            let needed = {
                let inner = server.intercom.inner.lock().unwrap();
                matches!(inner.daemon, Daemon::Off) && inner.machines.iter().any(|m| m.on)
            };
            if !needed || server.stopping() {
                break;
            }
            serve(server)
        };
        let wait = match tried {
            Ok(()) => {
                changed(server);
                settle(server);
                break;
            }
            Err((failure, why)) => {
                eprintln!("intercom: {why}");
                let (wait, told) = {
                    let mut inner = server.intercom.inner.lock().unwrap();
                    let wait = if failure == Failure::NoTailnet {
                        Some(TAILNET_WAIT)
                    } else {
                        inner.tries += 1;
                        TRIES.get(inner.tries - 1).copied()
                    };
                    // Said at once without a tailnet, which only a person
                    // brings back; else once it gives up.
                    let failed =
                        (failure == Failure::NoTailnet || wait.is_none()).then_some(failure);
                    (wait, std::mem::replace(&mut inner.failed, failed) != failed)
                };
                if told {
                    changed(server);
                }
                wait
            }
        };
        let Some(wait) = wait else { break };
        let until = Instant::now() + wait;
        while Instant::now() < until && !server.stopping() {
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    server.intercom.inner.lock().unwrap().reviving = false;
}

/// Have the sessions as reachable as the links say, in the background: called
/// whenever one starts, wakes, or changes its name or conversation. Costs
/// nothing while no machine is on.
pub(crate) fn settle(server: &Arc<Server>) {
    {
        let mut inner = server.intercom.inner.lock().unwrap();
        if !inner.machines.iter().any(|machine| machine.on) && inner.reached.is_empty() {
            return;
        }
        if inner.settling {
            inner.settle_again = true;
            return;
        }
        inner.settling = true;
    }
    apart("intercom-sessions", server, |server| {
        let mut tries = 0;
        loop {
            let settled = reach(&server);
            let stopping = server.stopping();
            {
                let mut inner = server.intercom.inner.lock().unwrap();
                if std::mem::take(&mut inner.settle_again) {
                    tries = 0;
                    continue;
                }
                tries += 1;
                if settled || tries == AGENT_TRIES || stopping {
                    inner.settling = false;
                    break;
                }
            }
            std::thread::sleep(AGENT_WAIT);
        }
        let _work = server.intercom.work.lock().unwrap();
        close_unneeded(&server);
    });
}

/// Ask every session's agent to be as reachable as the links say, all at
/// once; whether all answered. Only [`settle`] calls it, one at a time.
fn reach(server: &Arc<Server>) -> bool {
    let sessions = server.hosted();
    let old = |inner: &Inner| {
        let reached = inner.reached.values();
        reached.filter(|reached| reached.is == Reach::Old).count()
    };
    let (on, before, had_old) = {
        let mut inner = server.intercom.inner.lock().unwrap();
        let had_old = old(&inner);
        inner.reached.retain(|id, reached| {
            sessions
                .iter()
                .any(|session| session.id == *id && session.generation == reached.generation)
        });
        let on = inner.machines.iter().any(|machine| machine.on);
        // Not back yet: its return settles them.
        if on && matches!(inner.daemon, Daemon::Off) {
            return true;
        }
        (on, inner.reached.clone(), had_old)
    };
    let aliases = before.values().filter_map(|reached| match &reached.is {
        Reach::Here(alias) => Some(alias.clone()),
        _ => None,
    });
    let taken = Mutex::new(aliases.collect::<Vec<_>>());
    let answers: Vec<(&Hosted, Result<Option<Reach>, String>)> = std::thread::scope(|scope| {
        let asked: Vec<_> = sessions
            .iter()
            .map(|session| {
                let (had, taken) = (before.get(&session.id), &taken);
                // Given out in the order of the list, so those called the
                // same keep their names after a restart.
                let alias = on.then(|| reserve(session, had, taken)).flatten();
                let ask = move || {
                    if on {
                        turn_on(server, session, had, alias, taken).map(Some)
                    } else {
                        turn_off(server, session, had).map(|()| None)
                    }
                };
                (session, scope.spawn(ask))
            })
            .collect();
        asked
            .into_iter()
            .map(|(session, asked)| (session, asked.join().unwrap_or(Err("panicked".into()))))
            .collect()
    });
    let (mut settled, mut gone) = (true, false);
    let has_old = {
        let mut inner = server.intercom.inner.lock().unwrap();
        for (session, answer) in answers {
            let reached = answer.unwrap_or_else(|why| {
                eprintln!("intercom: session {}: {why}", session.id);
                gone |= why == NO_DAEMON;
                settled &= !on;
                None
            });
            match reached {
                Some(is) => {
                    let reached = Reached {
                        generation: session.generation,
                        title: session.title.clone(),
                        is,
                        again: false,
                    };
                    inner.reached.insert(session.id.clone(), reached);
                }
                None => {
                    inner.reached.remove(&session.id);
                }
            }
        }
        old(&inner)
    };
    if had_old != has_old {
        changed(server);
    }
    // A person's intercom ended: this machine's own takes its place.
    if gone && lost(server, None) {
        apart("intercom-revive", server, |server| revive(&server));
    }
    settled
}

/// Take a free alias for `session`; `None` when it keeps the one it has.
fn reserve(session: &Hosted, had: Option<&Reached>, taken: &Mutex<Vec<String>>) -> Option<String> {
    let mut taken = taken.lock().unwrap();
    if let Some(had) = had {
        match &had.is {
            Reach::Here(_) if had.title == session.title => return None,
            Reach::Here(alias) => taken.retain(|taken| taken != alias),
            _ if !had.again => return None,
            _ => {}
        }
    }
    let alias = names::alias(&session.title, taken.iter().map(String::as_str));
    taken.push(alias.clone());
    Some(alias)
}

/// Make `session` reachable as `alias`, or leave it as a person did.
fn turn_on(
    server: &Server,
    session: &Hosted,
    had: Option<&Reached>,
    mut alias: Option<String>,
    taken: &Mutex<Vec<String>>,
) -> Result<Reach, String> {
    let on = |alias: &str| ask(server, session, json!({"action": "on", "alias": alias}));
    if let Some(had) = had {
        match &had.is {
            Reach::Here(alias) if had.title == session.title => {
                if !had.again {
                    return Ok(had.is.clone());
                }
                match on(alias) {
                    Ok(_) => return Ok(had.is.clone()),
                    // Under another alias now: a person's.
                    Err(code) if code == REFUSED => {}
                    Err(code) => return Err(code),
                }
            }
            // It has another title: its alias follows.
            Reach::Here(_) => {
                ask(server, session, json!({"action": "off"}))?;
            }
            _ if !had.again => return Ok(had.is.clone()),
            _ => {}
        }
    }
    let state = || ask(server, session, json!({"action": "state"}));
    match state() {
        Ok(true) => return Ok(Reach::ByHand),
        Ok(false) => {}
        Err(code) if code == "unsupported_method" => return Ok(Reach::Old),
        Err(code) => return Err(code),
    }
    for _ in 0..ALIAS_TRIES {
        let alias = alias.take().unwrap_or_else(|| {
            let mut taken = taken.lock().unwrap();
            let alias = names::alias(&session.title, taken.iter().map(String::as_str));
            taken.push(alias.clone());
            alias
        });
        match on(&alias) {
            Ok(_) => return Ok(Reach::Here(alias)),
            // Someone else's, unless a person turned this one on meanwhile.
            Err(code) if code == REFUSED => {
                if state()? {
                    return Ok(Reach::ByHand);
                }
            }
            Err(code) => return Err(code),
        }
    }
    Err("its name is taken".into())
}

fn turn_off(server: &Server, session: &Hosted, had: Option<&Reached>) -> Result<(), String> {
    if had.is_some_and(|had| matches!(had.is, Reach::Here(_))) {
        ask(server, session, json!({"action": "off"}))?;
    }
    Ok(())
}

/// Send `session`'s agent one `session_intercom` request: whether it is
/// reachable then, or the code it refused with.
fn ask(server: &Server, session: &Hosted, params: Value) -> Result<bool, String> {
    let (tag, request) = (server.next(), "intercom");
    let payload = json!({
        "schema": pi_rpc::desktop_rpc::SCHEMA,
        "requestId": request,
        "method": "session_intercom",
        "params": params,
    });
    let command = relay::desktop_command(&payload.to_string(), tag)?;
    let (sink, records) = async_channel::unbounded();
    session.process.tap(sink);
    session
        .process
        .relay(command)
        .map_err(|error| format!("{error:#}"))?;
    let until = Instant::now() + AGENT_DEADLINE;
    loop {
        let record = match records.try_recv() {
            Ok(record) => record,
            Err(error) if error.is_closed() => return Err("its agent stopped".into()),
            Err(_) if Instant::now() > until => return Err("its agent did not answer".into()),
            Err(_) => {
                std::thread::sleep(Duration::from_millis(20));
                continue;
            }
        };
        if record["widgetKey"] != pi_rpc::desktop_rpc::WIDGET_KEY {
            continue;
        }
        let answer = relay::desktop_record(record, tag)
            .and_then(|record| {
                serde_json::from_str::<Value>(record["widgetLines"][0].as_str()?).ok()
            })
            .filter(|answer| answer["requestId"] == request);
        if let Some(answer) = answer {
            return if answer["ok"] == true {
                Ok(answer["data"]["on"] == true)
            } else {
                Err(answer["error"]["code"]
                    .as_str()
                    .unwrap_or("refused")
                    .to_string())
            };
        }
    }
}

struct Said {
    ok: bool,
    stdout: String,
    stderr: String,
}

/// `gentle-shell intercom <args>`, as this machine's sessions run it.
fn intercom(server: &Server, args: &[&str]) -> Result<std::process::Command, Failed> {
    let backend = pi_rpc::resolve_backend(server.dir())
        .map_err(|error| (Failure::OldShell, format!("{error:#}")))?;
    Ok(backend.launcher_command(std::iter::once("intercom").chain(args.iter().copied())))
}

/// Run `gentle-shell intercom <args>` to its end. `token` goes to its input
/// and nowhere else: neither it nor what the command prints is logged.
fn run(server: &Server, args: &[&str], token: Option<&Token>) -> Result<Said, Failed> {
    let broken = |why: String| (Failure::Broken, format!("intercom {}: {why}", args[0]));
    let io = |error: std::io::Error| broken(error.to_string());
    let mut command = intercom(server, args)?;
    match token {
        Some(token) => {
            let (read, mut write) = std::io::pipe().map_err(io)?;
            write
                .write_all(format!("{}\n", token.reveal()).as_bytes())
                .map_err(io)?;
            command.stdin(read);
        }
        None => {
            command.stdin(Stdio::null());
        }
    }
    let (mut errors, write) = std::io::pipe().map_err(io)?;
    command.stderr(write);
    let ran = pi_rpc::output_within(&mut command, COMMAND_DEADLINE);
    // Its end of the pipe goes with it.
    drop(command);
    let (ok, stdout) = ran.ok_or_else(|| broken("it did not end in time".into()))?;
    let mut stderr = String::new();
    errors.read_to_string(&mut stderr).map_err(io)?;
    Ok(Said { ok, stdout, stderr })
}

/// What a command that succeeded printed; why it failed, otherwise.
fn json_of(said: Said) -> Result<Value, Failed> {
    if !said.ok {
        return Err((Failure::Broken, first_line(&said.stderr)));
    }
    serde_json::from_str(&said.stdout)
        .map_err(|_| (Failure::Broken, "it did not answer in JSON".into()))
}

fn first_line(text: &str) -> String {
    let line = text.lines().next().unwrap_or("it ended without a word");
    line.chars().take(300).collect()
}

fn log(what: &str, done: Result<(), Failed>) {
    if let Err((_, why)) = done {
        eprintln!("intercom: could not {what}: {why}");
    }
}

fn apart(name: &str, server: &Arc<Server>, work: impl FnOnce(Arc<Server>) + Send + 'static) {
    let server = server.clone();
    if let Err(error) = std::thread::Builder::new()
        .name(name.into())
        .spawn(move || work(server))
    {
        eprintln!("intercom: {error}");
    }
}
