//! The machines this computer reaches. Each one is added from the pairing
//! link its host shows (Configuration → Remote access → Machines): this
//! computer pairs with it under the name the person gives, pins its key and
//! saves it in `<remote>/machines.json` (`gentle_core::remote_machines`),
//! next to `identity.key`, the key this computer is known by as a host and
//! as a device alike. While the app is open each machine is kept connected:
//! a connection that drops, fails or is refused is tried again every
//! [`RETRY`].
//!
//! A connected machine lists its sessions, and a tab follows one through
//! the machine's connection ([`follow`]): what the host sends for a session
//! goes to the tabs following it. When the connection drops they show they
//! are reconnecting, and once it is back they attach again and get a fresh
//! snapshot.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::Duration;

use gentle_core::remote_machines::{self, Machine as Saved};
use gpui_kit::*;
use pi_rpc::Incoming;
use pi_rpc::remote::{Connection, Identity, PairingLink, RemoteSession};
use serde_json::{Value, json};

use super::{Remote, SessionRef};

/// The machine list, in the host's directory.
const FILE: &str = "machines.json";

/// How long a machine waits before it is tried again.
const RETRY: Duration = Duration::from_secs(5);

const BAD_LINK: &str = "That isn't a pairing link. Copy the whole link the other machine \
                        shows, starting with gentle-shell://pair.";
const BAD_CODE: &str = "The pairing code is wrong, expired or already used. Create a new \
                        code on the other machine and paste its link.";
const NO_DIR: &str = "This system has no data folder for the machine list.";
const GONE: &str = "This machine is no longer in the list of machines.";
const OPEN: &str = "This session is already open in a tab.";

/// How a machine's connection stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    Connecting,
    Connected,
    /// Why it can't be reached; it is tried again.
    Unreachable(String),
    /// Why it, or this computer, refused the connection; it is tried again.
    Refused(String),
}

/// A machine this computer reaches.
pub struct Machine {
    pub saved: Saved,
    pub state: State,
    /// Its sessions (id, title) as it last listed them, while connected.
    pub sessions: Vec<(String, String)>,
    connection: Option<Arc<Connection>>,
    /// The tabs following its sessions.
    followers: Vec<Weak<RemoteSession>>,
    /// Connects, reads and reconnects; dropping it closes the connection.
    _follow: Task<()>,
}

pub(super) struct Machines {
    /// `<app data dir>/remote`; `None` when the system has no data dir.
    dir: Option<PathBuf>,
    pub(super) list: Vec<Machine>,
    /// Why the list could not be read or saved.
    pub(super) error: Option<String>,
    pub(super) adding: bool,
    pub(super) add_error: Option<String>,
    /// This computer's key, read on first use.
    identity: Option<Identity>,
    _adding: Task<()>,
}

impl Machines {
    /// Read the saved machines and start connecting to each.
    pub(super) fn load(dir: Option<PathBuf>, cx: &mut App) -> Self {
        let mut machines = Self {
            dir,
            list: Vec::new(),
            error: None,
            adding: false,
            add_error: None,
            identity: None,
            _adding: Task::ready(()),
        };
        let saved = match machines.dir.as_deref().map(read) {
            None => Vec::new(),
            Some(Ok(saved)) => saved,
            Some(Err(error)) => {
                machines.error = Some(error);
                Vec::new()
            }
        };
        if saved.is_empty() {
            return machines;
        }
        match machines.identity() {
            Ok(identity) => {
                machines.list = saved
                    .into_iter()
                    .map(|saved| Machine::follow(saved, identity.clone(), None, cx))
                    .collect();
            }
            Err(error) => machines.error = Some(error),
        }
        machines
    }

    fn identity(&mut self) -> Result<Identity, String> {
        if let Some(identity) = &self.identity {
            return Ok(identity.clone());
        }
        let dir = self.dir.as_deref().ok_or(NO_DIR)?;
        let identity = Identity::load_or_create(dir).map_err(|err| format!("{err:#}"))?;
        self.identity = Some(identity.clone());
        Ok(identity)
    }

    /// Read the saved list, `edit` it and save it; the list saved.
    fn change(&self, edit: impl FnOnce(&mut Vec<Saved>)) -> Result<Vec<Saved>, String> {
        let dir = self.dir.as_deref().ok_or(NO_DIR)?;
        let mut list = read(dir)?;
        edit(&mut list);
        write(dir, &list)?;
        Ok(list)
    }
}

impl Machine {
    /// Keep `saved` connected, starting with `connection` when there is one.
    fn follow(
        saved: Saved,
        identity: Identity,
        connection: Option<Connection>,
        cx: &mut App,
    ) -> Self {
        let state = if connection.is_some() {
            State::Connected
        } else {
            State::Connecting
        };
        let target = saved.clone();
        let follow = cx.spawn(async move |cx| {
            let mut next = connection;
            loop {
                let connected = match next.take() {
                    Some(connection) => Ok(connection),
                    None => {
                        let (target, identity) = (target.clone(), identity.clone());
                        on_own_thread(move || {
                            pi_rpc::remote::connect(
                                &target.host,
                                target.port,
                                &target.fingerprint,
                                &identity,
                            )
                        })
                        .await
                    }
                };
                let state = match connected {
                    Ok(connection) => {
                        let incoming = connection.incoming();
                        let connection = Arc::new(connection);
                        cx.update(|cx| attached(&target.fingerprint, connection, cx));
                        let mut refused = None;
                        while let Ok(message) = incoming.recv().await {
                            // After `hello`: the host can't serve it now.
                            if message["type"] == "refused" {
                                let reason = message["reason"].as_str().unwrap_or("no reason");
                                refused = Some(refused_by_host(reason));
                            } else {
                                cx.update(|cx| route(&target.fingerprint, &message, cx));
                            }
                        }
                        cx.update(|cx| lost(&target.fingerprint, cx));
                        refused.unwrap_or(State::Connecting)
                    }
                    Err(error) => failure(&error, &target, false),
                };
                cx.update(|cx| set_state(&target.fingerprint, state, cx));
                cx.background_executor().timer(RETRY).await;
            }
        });
        Self {
            saved,
            state,
            sessions: Vec::new(),
            connection: None,
            followers: Vec::new(),
            _follow: follow,
        }
    }

    /// The tabs following its sessions, while they do.
    fn followers(&mut self) -> Vec<Arc<RemoteSession>> {
        self.followers
            .retain(|follower| follower.upgrade().is_some_and(|f| f.following()));
        self.followers.iter().filter_map(Weak::upgrade).collect()
    }
}

/// The machine whose key is `fingerprint`.
fn machine<'a>(fingerprint: &str, cx: &'a mut App) -> Option<&'a mut Machine> {
    if !cx.has_global::<Remote>() {
        return None;
    }
    let machines = &mut cx.global_mut::<Remote>().machines;
    machines
        .list
        .iter_mut()
        .find(|machine| machine.saved.fingerprint == fingerprint)
}

/// Run `reach` (connecting or pairing) on a thread of its own and wait for
/// it: it blocks, resolving the name without a bound and then for up to the
/// handshake's deadline, and the shared background executor may have only
/// two threads, which a few machines that are down would hold.
async fn on_own_thread(
    reach: impl FnOnce() -> anyhow::Result<Connection> + Send + 'static,
) -> anyhow::Result<Connection> {
    let (done, result) = async_channel::bounded(1);
    std::thread::Builder::new()
        .name("remote-reach".into())
        .spawn(move || {
            let _ = done.send_blocking(reach());
        })?;
    result
        .recv()
        .await
        .unwrap_or_else(|_| Err(anyhow::anyhow!("the connecting thread stopped")))
}

fn set_state(fingerprint: &str, state: State, cx: &mut App) {
    if let Some(machine) = machine(fingerprint, cx)
        && machine.state != state
    {
        machine.state = state;
        cx.refresh_windows();
    }
}

/// `connection` to the machine is up: it is asked for its sessions, and
/// the tabs following them attach again.
fn attached(fingerprint: &str, connection: Arc<Connection>, cx: &mut App) {
    let Some(machine) = machine(fingerprint, cx) else {
        return;
    };
    let _ = connection.send(&json!({"type": "list"}));
    for follower in machine.followers() {
        follower.attach(connection.clone());
    }
    machine.connection = Some(connection);
    machine.state = State::Connected;
    cx.refresh_windows();
}

/// Give `message` from the machine to whom it is for: its session list to
/// the machine, a session's messages to the tabs following that session.
fn route(fingerprint: &str, message: &Value, cx: &mut App) {
    let Some(machine) = machine(fingerprint, cx) else {
        return;
    };
    if message["type"] == "sessions" {
        machine.sessions = message["sessions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|s| Some((s["id"].as_str()?.into(), s["title"].as_str()?.into())))
            .collect();
        cx.refresh_windows();
    } else if let Some(session) = message["session"].as_str() {
        for follower in machine.followers() {
            if follower.session() == session {
                follower.deliver(message);
            }
        }
    }
}

/// The connection to the machine is gone: its tabs show they reconnect.
fn lost(fingerprint: &str, cx: &mut App) {
    let Some(machine) = machine(fingerprint, cx) else {
        return;
    };
    machine.connection = None;
    machine.sessions.clear();
    for follower in machine.followers() {
        follower.lost();
    }
    cx.refresh_windows();
}

/// Follow `at` in a tab: what its host sends for it comes on the receiver.
/// It attaches now when its machine is connected, else once it is.
pub fn follow(
    at: &SessionRef,
    cx: &mut App,
) -> Result<(Arc<RemoteSession>, async_channel::Receiver<Incoming>), String> {
    let machine = machine(&at.machine, cx).ok_or(GONE)?;
    let followers = machine.followers();
    if followers.iter().any(|f| f.session() == at.session) {
        return Err(OPEN.into());
    }
    let (follower, incoming) = RemoteSession::new(&at.session);
    match &machine.connection {
        Some(connection) => follower.attach(connection.clone()),
        None => follower.lost(),
    }
    machine.followers.push(Arc::downgrade(&follower));
    Ok((follower, incoming))
}

fn refused_by_host(reason: &str) -> State {
    let reason = reason.trim_end_matches('.');
    State::Refused(format!("The other machine refused: {reason}."))
}

/// Why reaching `target` failed, in plain words. `pairing`: it was being
/// added, so nothing was saved.
pub(super) fn failure(error: &anyhow::Error, target: &Saved, pairing: bool) -> State {
    if error.is::<pi_rpc::remote::Unreachable>() {
        return State::Unreachable(format!(
            "Couldn't reach {}:{}. Check that the other machine is on, hosting and \
             reachable from this network. ({error:#})",
            target.host, target.port
        ));
    }
    if let Some(reason) = error.to_string().strip_prefix("the host refused: ") {
        return match reason {
            "the pairing code is wrong, expired or already used" => State::Refused(BAD_CODE.into()),
            _ => refused_by_host(reason),
        };
    }
    if error
        .root_cause()
        .to_string()
        .ends_with("the host's key does not match the pinned fingerprint")
    {
        return State::Refused(if pairing {
            "The machine that answered isn't the one that made this link: its key \
             doesn't match. Nothing was saved."
                .into()
        } else {
            "The machine that answered isn't the one paired: its key changed. If it was \
             set up again, remove it and pair again."
                .into()
        });
    }
    State::Refused(format!(
        "Couldn't connect to {}:{}: {error:#}.",
        target.host, target.port
    ))
}

/// Pair with the machine whose pairing link is `link`, this computer named
/// `device` there, and save it. A machine paired again keeps its name.
pub fn add(link: &str, device: &str, cx: &mut App) {
    if !cx.has_global::<Remote>() {
        return;
    }
    let machines = &mut cx.global_mut::<Remote>().machines;
    if machines.adding {
        return;
    }
    let checked = PairingLink::parse(link.trim())
        .map_err(|_| BAD_LINK.to_string())
        .and_then(|link| {
            let device = remote_machines::parse_name(device)
                .map_err(|_| "Enter a name for this computer.".to_string())?;
            Ok((link, device, machines.identity()?))
        });
    let (link, device, identity) = match checked {
        Ok(checked) => checked,
        Err(error) => {
            machines.add_error = Some(error);
            cx.refresh_windows();
            return;
        }
    };
    machines.adding = true;
    machines.add_error = None;
    let pairing = cx.spawn(async move |cx| {
        let paired = {
            let (link, identity) = (link.clone(), identity.clone());
            on_own_thread(move || pi_rpc::remote::pair(&link, &device, &identity)).await
        };
        cx.update(|cx| paired_with(link, identity, paired, cx));
    });
    cx.global_mut::<Remote>().machines._adding = pairing;
    cx.refresh_windows();
}

/// Pairing with `link` ended: save the machine and keep it connected, or
/// say why not.
fn paired_with(
    link: PairingLink,
    identity: Identity,
    paired: anyhow::Result<Connection>,
    cx: &mut App,
) {
    let machines = &mut cx.global_mut::<Remote>().machines;
    machines.adding = false;
    let new = Saved {
        name: link.host.clone(),
        host: link.host,
        port: link.port,
        fingerprint: link.fingerprint,
    };
    let connection = match paired {
        Ok(connection) => connection,
        Err(error) => {
            machines.add_error = Some(match failure(&error, &new, true) {
                State::Unreachable(words) | State::Refused(words) => words,
                State::Connecting | State::Connected => format!("{error:#}"),
            });
            cx.refresh_windows();
            return;
        }
    };
    let saved = machines.change(|list| remote_machines::add(list, new.clone()));
    let saved = match saved {
        Ok(list) => list
            .into_iter()
            .find(|saved| saved.fingerprint == new.fingerprint)
            .unwrap_or(new),
        Err(error) => {
            machines.add_error = Some(format!(
                "Paired, but the machine list couldn't be saved: {error}"
            ));
            cx.refresh_windows();
            return;
        }
    };
    machines.error = None;
    let fingerprint = saved.fingerprint.clone();
    let mut machine = Machine::follow(saved, identity, Some(connection), cx);
    let list = &mut cx.global_mut::<Remote>().machines.list;
    match list
        .iter_mut()
        .find(|known| known.saved.fingerprint == fingerprint)
    {
        Some(known) => {
            machine.followers = std::mem::take(&mut known.followers);
            *known = machine;
        }
        None => list.push(machine),
    }
    cx.refresh_windows();
}

/// Forget the machine whose key is `fingerprint`: its connection closes.
pub fn remove(fingerprint: &str, cx: &mut App) {
    if !cx.has_global::<Remote>() {
        return;
    }
    let machines = &mut cx.global_mut::<Remote>().machines;
    match machines.change(|list| list.retain(|saved| saved.fingerprint != fingerprint)) {
        Ok(_) => {
            machines.error = None;
            for machine in &mut machines.list {
                if machine.saved.fingerprint == fingerprint {
                    for follower in machine.followers() {
                        follower.end(GONE.into());
                    }
                }
            }
            machines
                .list
                .retain(|machine| machine.saved.fingerprint != fingerprint);
        }
        Err(error) => machines.error = Some(error),
    }
    cx.refresh_windows();
}

/// Call the machine whose key is `fingerprint` `name`, or say why `name`
/// can't be one. A save that fails is kept in the list's error.
pub fn rename(fingerprint: &str, name: &str, cx: &mut App) -> Result<(), &'static str> {
    let name = remote_machines::parse_name(name)?;
    if !cx.has_global::<Remote>() {
        return Ok(());
    }
    let machines = &mut cx.global_mut::<Remote>().machines;
    let saved = machines.change(|list| {
        if let Some(saved) = list.iter_mut().find(|s| s.fingerprint == fingerprint) {
            saved.name = name.clone();
        }
    });
    match saved {
        Ok(_) => {
            machines.error = None;
            if let Some(machine) = machines
                .list
                .iter_mut()
                .find(|machine| machine.saved.fingerprint == fingerprint)
            {
                machine.saved.name = name;
            }
        }
        Err(error) => machines.error = Some(error),
    }
    cx.refresh_windows();
    Ok(())
}

/// The saved machines; none when the file doesn't exist yet.
fn read(dir: &Path) -> Result<Vec<Saved>, String> {
    let path = dir.join(FILE);
    match std::fs::read_to_string(&path) {
        Ok(text) => remote_machines::parse(&text).map_err(|e| format!("{} is {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(format!("Couldn't read {}: {e}", path.display())),
    }
}

/// Save `list` atomically: a temp file renamed over the list.
fn write(dir: &Path, list: &[Saved]) -> Result<(), String> {
    let path = dir.join(FILE);
    let temp = dir.join(format!(".{FILE}.{}.tmp", std::process::id()));
    let written = std::fs::create_dir_all(dir)
        .and_then(|()| std::fs::write(&temp, remote_machines::to_text(list)))
        .and_then(|()| std::fs::rename(&temp, &path));
    written.map_err(|e| {
        let _ = std::fs::remove_file(&temp);
        format!("Couldn't save {}: {e}", path.display())
    })
}
