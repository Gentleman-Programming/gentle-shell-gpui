//! Remote access: this machine as a host other machines reach. On or off,
//! where it listens and the address others dial live in Configuration →
//! Remote access and in the app's `settings.json` (`remoteHost`, modeled by
//! `gentle_core::remote_host`). This machine's `gentle-shell-server` hosts:
//! the app gives it the setting whenever it connects and when it changes,
//! asks it for pairing codes and its paired devices, and shows what it
//! answers. The server keeps listening after the app quits, so a paired
//! device reaches the agents running here. The title bar shows a Host chip
//! while it listens.
//!
//! The other way round, this computer reaches machines it paired with
//! (`machines.rs`): each is added from its pairing link, saved next to this
//! computer's identity and kept connected while the app is open. Their
//! sessions open as conversation-only tabs ([`OpenSession`]).

use std::net::SocketAddr;
use std::path::PathBuf;
use std::rc::Rc;

use gentle_core::remote_host::RemoteHost;
use gpui_kit::*;
use pi_rpc::remote::Device;
use pi_rpc::remote::relay::{self as wire, HostSetting, Hosting};
use serde_json::Value;

use crate::shared::{data_dir, qr::Qr, themes};

mod machines;
#[cfg(test)]
mod tests;

pub use gentle_core::remote_machines::Machine as SavedMachine;
pub use machines::{
    AddVia, Machine, State as MachineState, add as add_machine, add_server, browse,
    close as close_session, follow, open_session, opening as opening_session,
    remove as remove_machine, rename as rename_machine, start_here, this_machine,
};

/// One of a machine's sessions, as a tab follows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionRef {
    /// The machine's key fingerprint.
    pub machine: String,
    pub machine_name: String,
    /// The host's id of the session.
    pub session: String,
    pub title: String,
}

/// Open `SessionRef` as a tab of the shown workspace.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = remote, no_json)]
pub struct OpenSession(pub SessionRef);

/// Browse the folders of the machine whose key it is, to start a session in
/// one (the folder explorer, on that machine).
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = remote, no_json)]
pub struct BrowseMachine(pub String);

/// The color a session status of `tone` is drawn in.
pub fn status_color(tone: gentle_core::remote_machines::Tone) -> gpui_kit::Hsla {
    use crate::shared::ui;
    use gentle_core::remote_machines::Tone;
    match tone {
        Tone::Working => ui::accent(),
        Tone::Waiting => ui::warning(),
        Tone::Error => ui::danger(),
        Tone::Quiet => ui::faint(),
    }
}

/// Why a remote tab's Files, Git, Terminal and Browser show nothing: they
/// read this computer, and its agent runs on `machine`.
pub fn conversation_only(machine: &str) -> String {
    format!(
        "This tab's agent runs on {machine}. Files, Git, Terminal and Browser show this \
         computer, so they aren't available for it; its conversation is."
    )
}

/// A loopback port for a test host, free when chosen. It comes from
/// 20000-29999, which no system hands out for port 0 (the ephemeral ranges
/// start at 32768 or 49152), so tests that bind port 0 in parallel can't
/// take it between this choice and the host's listen. A port counts as free
/// when nothing answers on it: probing by binding would leave a listening
/// socket that a child another test is forking can hold on to until it
/// execs, and the host's listen would then fail.
#[cfg(test)]
pub(crate) fn test_port() -> u16 {
    use std::sync::atomic::{AtomicU16, Ordering};
    static NEXT: AtomicU16 = AtomicU16::new(0);
    let start = (std::process::id() % 10_000) as u16;
    (0..10_000)
        .map(|_| 20_000 + (start + NEXT.fetch_add(1, Ordering::SeqCst)) % 10_000)
        .find(|port| {
            let address = std::net::SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, *port));
            std::net::TcpStream::connect_timeout(&address, std::time::Duration::from_millis(200))
                .is_err()
        })
        .expect("a free port in 20000-29999")
}

/// Key of the app's `settings.json`.
const KEY: &str = "remoteHost";

/// A pairing code on screen: the link a device opens, and its QR.
pub struct Pairing {
    pub link: String,
    pub qr: Rc<Qr>,
}

pub struct Remote {
    setting: RemoteHost,
    /// The app's `settings.json`, where the setting is saved.
    store: Option<PathBuf>,
    /// Why the last change could not be saved: it applies until the app
    /// closes, and the saved value is read at the next start.
    save_error: Option<String>,
    /// How this machine's server says its host stands; `None` while the
    /// server isn't connected.
    hosting: Option<Hosting>,
    /// The code asked for last, or why it could not be minted; `None` while
    /// the server mints it too.
    pairing: Option<Result<Pairing, String>>,
    /// The `pair` id of the code asked for last.
    pairing_id: Option<String>,
    pairings: u64,
    devices: Vec<Device>,
    /// Why the server could not do what was asked of its host (read the
    /// devices, revoke one, apply the setting).
    devices_error: Option<String>,
    /// The machines this computer reaches.
    machines: machines::Machines,
}

impl Global for Remote {}

/// The `gentle-shell-server` this app runs for this machine's agents: the
/// one beside its own program (the installers put it there), else one on
/// the PATH. With it, what its environment needs: an isolated app
/// (`GENTLE_SHELL_GPUI_DATA_DIR`) gets a server of its own, in its folder.
pub(crate) fn this_machine_server() -> anyhow::Result<(PathBuf, Vec<(String, std::ffi::OsString)>)>
{
    let name = if cfg!(windows) {
        "gentle-shell-server.exe"
    } else {
        "gentle-shell-server"
    };
    let beside = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(name)))
        .filter(|program| program.is_file());
    let program = beside
        .or_else(|| pi_rpc::find_program("gentle-shell-server"))
        .ok_or_else(|| {
            anyhow::anyhow!(
                "gentle-shell-server isn't installed beside this app nor on the PATH, so \
                 local agents run inside the app and stop when it quits"
            )
        })?;
    let mut env = Vec::new();
    if data_dir::overridden()
        && let Some(dir) = data_dir::app()
    {
        env.push((
            "GENTLE_SHELL_SERVER_DIR".to_string(),
            dir.join("server").into_os_string(),
        ));
    }
    Ok((program, env))
}

/// Read the saved setting and reach this machine's server, which hosts.
pub fn init(cx: &mut App) {
    load(
        themes::store_path(),
        data_dir::app().map(|dir| dir.join("remote")),
        true,
        cx,
    );
}

/// [`init`] with the settings file and this computer's identity folder
/// given; this machine's server is reached when `this_machine`.
pub(crate) fn load(store: Option<PathBuf>, dir: Option<PathBuf>, this_machine: bool, cx: &mut App) {
    let host_name = sysinfo::System::host_name().unwrap_or_default();
    let saved = store
        .as_deref()
        .and_then(|path| themes::read_key(path, KEY));
    let setting = RemoteHost::from_json(saved.as_ref(), &host_name);
    let machines = machines::Machines::load(dir, this_machine, cx);
    cx.set_global(Remote {
        setting,
        store,
        save_error: None,
        hosting: None,
        pairing: None,
        pairing_id: None,
        pairings: 0,
        devices: Vec::new(),
        devices_error: None,
        machines,
    });
}

pub fn get(cx: &App) -> Option<&Remote> {
    cx.try_global::<Remote>()
}

/// Where this machine listens for other machines; `None` while it doesn't.
pub fn listening(cx: &App) -> Option<SocketAddr> {
    get(cx)?.listening()
}

impl Remote {
    pub fn setting(&self) -> &RemoteHost {
        &self.setting
    }

    pub fn listening(&self) -> Option<SocketAddr> {
        self.hosting.as_ref()?.listening
    }

    /// Why it isn't listening although it is on: the server's reason, or
    /// that the server isn't connected.
    pub fn error(&self) -> Option<&str> {
        match &self.hosting {
            Some(hosting) => hosting.error.as_deref(),
            None => self
                .setting
                .enabled
                .then_some("this machine's gentle-shell-server isn't connected"),
        }
    }

    pub fn save_error(&self) -> Option<&str> {
        self.save_error.as_deref()
    }

    pub fn pairing(&self) -> Option<&Result<Pairing, String>> {
        self.pairing.as_ref()
    }

    pub fn devices(&self) -> &[Device] {
        &self.devices
    }

    pub fn devices_error(&self) -> Option<&str> {
        self.devices_error.as_deref()
    }

    /// The machines this computer reaches, in the order they were added.
    pub fn machines(&self) -> &[Machine] {
        &self.machines.list
    }

    /// Why the machine list could not be read or saved.
    pub fn machines_error(&self) -> Option<&str> {
        self.machines.error.as_deref()
    }

    /// A machine is being paired.
    pub fn adding_machine(&self) -> bool {
        self.machines.adding
    }

    /// Why the last machine could not be added.
    pub fn add_machine_error(&self) -> Option<&str> {
        self.machines.add_error.as_deref()
    }

    /// Which form the last add came from.
    pub fn add_via(&self) -> AddVia {
        self.machines.add_via
    }

    /// What the last add that worked did.
    pub fn added_machine(&self) -> Option<&str> {
        self.machines.added.as_deref()
    }

    /// How many adds have worked; it changes with each.
    pub fn adds(&self) -> u64 {
        self.machines.adds
    }

    /// The setting as the server takes it.
    fn host_setting(&self) -> HostSetting {
        HostSetting {
            enabled: self.setting.enabled,
            address: self.setting.listen,
            port: self.setting.port,
        }
    }
}

/// Save a new setting and give it to this machine's server: switching on
/// listens, switching off stops, and a new address or port listens there
/// instead. A code on screen goes: the server retires it, as it carries the
/// old address or port. The caller has validated it
/// (`gentle_core::remote_host`).
pub fn set(setting: RemoteHost, cx: &mut App) {
    if !cx.has_global::<Remote>() {
        return;
    }
    let remote = cx.global_mut::<Remote>();
    // The same value again only matters when it is on and not listening:
    // choosing On after a failed listen tries once more.
    let retry = setting.enabled && remote.listening().is_none();
    if remote.setting == setting && !retry {
        return;
    }
    remote.setting = setting.clone();
    remote.pairing = None;
    remote.pairing_id = None;
    // Written here, in order: two saves on other threads could land
    // swapped and leave the earlier choice on disk.
    if let Some(path) = &remote.store {
        remote.save_error = themes::write_key(path, KEY, setting.to_json())
            .err()
            .map(|err| err.to_string());
    }
    let message = wire::host(Some(&remote.host_setting()));
    // Not connected: it gets the setting when it connects.
    let _ = machines::tell_this_machine(&message, cx);
    cx.refresh_windows();
}

/// This machine's server connected: it gets the setting, which it saves
/// and listens by, and is asked for its devices.
pub(crate) fn this_machine_connected(connection: &pi_rpc::remote::Connection, cx: &App) {
    let Some(remote) = get(cx) else {
        return;
    };
    let _ = connection.send(&wire::host(Some(&remote.host_setting())));
    let _ = connection.send(&serde_json::json!({"type": "devices"}));
}

/// This machine's server went: nothing listens that the app can tell.
pub(crate) fn this_machine_lost(cx: &mut App) {
    if !cx.has_global::<Remote>() {
        return;
    }
    let remote = cx.global_mut::<Remote>();
    remote.hosting = None;
    if remote.pairing_id.take().is_some() {
        remote.pairing = None;
    }
}

/// Take `message` from this machine's server when it is about its host;
/// whether it was.
pub(crate) fn heard_from_this_machine(message: &Value, cx: &mut App) -> bool {
    if !cx.has_global::<Remote>() {
        return false;
    }
    let remote = cx.global_mut::<Remote>();
    let id = message["id"].as_str();
    let asked = id.is_some() && id == remote.pairing_id.as_deref();
    match message["type"].as_str() {
        Some("hosting") => remote.hosting = wire::parse_hosting(message),
        Some("devices") => {
            remote.devices = wire::parse_devices(message);
            remote.devices_error = None;
        }
        Some("pairing") if asked => {
            remote.pairing_id = None;
            let link = message["link"].as_str().unwrap_or_default().to_string();
            remote.pairing = Some(match Qr::new(&link) {
                Some(qr) => Ok(Pairing {
                    link,
                    qr: Rc::new(qr),
                }),
                None => Err("The pairing link is too long for a QR code.".into()),
            });
        }
        Some("error") if asked => {
            remote.pairing_id = None;
            remote.pairing = Some(Err(message["message"]
                .as_str()
                .unwrap_or("this machine's server could not make a code")
                .to_string()));
        }
        // What it refused of its host has neither a session nor an id.
        Some("error") if message.get("session").is_none() && id.is_none() => {
            remote.devices_error = message["message"].as_str().map(str::to_string);
        }
        _ => return false,
    }
    cx.refresh_windows();
    true
}

/// Ask this machine's server for a pairing code for the address others
/// reach this machine by and the port it listens on. Only while listening.
pub fn new_pairing(cx: &mut App) {
    if !cx.has_global::<Remote>() {
        return;
    }
    let remote = cx.global_mut::<Remote>();
    if remote.listening().is_none() {
        return;
    }
    remote.pairings += 1;
    let id = format!("pair-{}", remote.pairings);
    let message = wire::pair(&id, &remote.setting.reach);
    remote.pairing_id = Some(id);
    remote.pairing = None;
    if let Err(error) = machines::tell_this_machine(&message, cx) {
        let remote = cx.global_mut::<Remote>();
        remote.pairing_id = None;
        remote.pairing = Some(Err(error));
    }
    cx.refresh_windows();
}

/// Remove the device with public key `key`: the server closes its
/// connections and refuses its next one. What it already started (a run,
/// a shell command) keeps going until it ends or is stopped here.
pub fn revoke(key: &str, cx: &mut App) {
    if !cx.has_global::<Remote>() {
        return;
    }
    if let Err(error) = machines::tell_this_machine(&wire::revoke(key), cx) {
        cx.global_mut::<Remote>().devices_error = Some(error);
    }
    cx.refresh_windows();
}
