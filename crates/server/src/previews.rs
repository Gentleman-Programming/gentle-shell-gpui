//! Previews: what this machine serves on loopback for the phone to open
//! through the preview gateway (`gateway.rs`), as `GET api/previews` of
//! phone access (`web.rs`) answers it:
//!
//! ```text
//! {"gateway":{"port":47473,"url":"https://box.tail1.ts.net:8444"|null,
//!   "command":"tailscale serve --bg --https=8444 http://127.0.0.1:47473"|null,
//!   "key":"<64 hex digits>"|null,"error":null|"why"},
//!  "machines":[{"machine":"this","name":"box","servers":[{"port":5173,
//!   "title":"Vite App"|null,"process":"node"|null,"pid":123|null,
//!   "name":"web-app"|null,"folder":"/Users/me/urbanmate/apps/web"|null,
//!   "project":"/Users/me/urbanmate"|null,"command":"vite"|null}],
//!   "devices":{"port":51576,"booted":[{"id":"<udid or adb serial>",
//!   "name":"iPhone 17","platform":"ios"|"android"}],"read":true|false,
//!   "error":null|"why"}|null,
//!   "error":null|"why"}]}
//! ```
//!
//! - Servers: this machine's TCP listeners on `127.0.0.1`, `::1` or every
//!   address, all the gateway reaches
//!   (`lsof` on macOS and other Unix systems, `/proc/net/tcp` and `tcp6` on
//!   Linux, `netstat` on Windows), one per port, without phone access's
//!   port, the gateway's, the device hub's, or this server's own. Of
//!   several processes on one port, the one the gateway reaches there
//!   ([`reached_first`]: on 127.0.0.1, then every address, then ::1),
//!   asked at its own address ([`addresses`]). Only a
//!   project's: its process works in one of this machine's projects
//!   ([`project_root`] of each session's folder, live or saved: the git
//!   repository it is in, else the folder), as `lsof` (one call for them
//!   all) or `/proc/<pid>/cwd` on Linux says; one whose process or folder
//!   can't be read is left out, so a server of Docker's or another tool's
//!   isn't listed. Windows can't say a process's folder: there every server
//!   is. When those folders can't be read at all (`lsof` didn't answer
//!   within [`LIST_DEADLINE`]), as when the ports can't be listed, `error`
//!   says why, with the servers last listed within [`LISTED_FOR`] (else
//!   none), their titles kept. Nor is Maestro's (its viewer, its Studio): a
//!   process whose command
//!   line (one `ps -ww -o pid=,command=` for them all, `/proc/<pid>/cmdline`
//!   on Linux) names Maestro, in any case, isn't asked anything, and a
//!   server whose page is titled `Maestro Viewer` is left out once that
//!   title is known; nor Engram's, the memory ([`is_engram`]): a process
//!   whose own program is `engram`, by its file's name, isn't asked
//!   anything either, while a project or a folder named engram is listed as
//!   any (on Windows, where its program isn't known, Engram's stays listed).
//!   Each server says which it is: `name`, the `name` of
//!   the nearest `package.json` from its process's folder up to its project
//!   ([`server_name`]), else that folder from the project's parent
//!   (`urbanmate/apps/web`); `folder`, that folder, resolved; `project`,
//!   its project's, resolved; `command`, short ([`short_command`]): the title a process gave itself
//!   (`next-server (v16.3.6)`), an interpreter's script and the argument
//!   after it (`vite`, `next dev`; past the interpreter's options and their
//!   values, none for code given inline), else its program; its process's
//!   name without a command line. On Windows `name`, `folder` and `project`
//!   are null and `command` is its process's name. Each left is told apart
//!   ([`CLASSIFY_DEADLINE`] each, [`PROBES_AT_ONCE`] at once) with a request
//!   no HTTP server takes ([`classifying`]), which its HTTP layer refuses
//!   by itself (400) before any app sees it, so a slow app (`next-server`
//!   rendering for seconds) is told as fast as any: listed when it answers
//!   HTTP. One that answers that nothing at all (it closes, say) is asked a
//!   well-formed `GET /` ([`plainly`]) within as long. Its title comes
//!   apart, in the background ([`Titles`]): `GET /` within
//!   [`TITLE_DEADLINE`], [`TITLES_AT_ONCE`] at once, the `<title>` of an
//!   HTML answer within its first [`TITLE_WITHIN`] bytes
//!   ([`title_element`]); a whole 2xx
//!   page's is kept per process and port while that process listens there;
//!   any other (no title, a redirect, a 404's page, one that couldn't be
//!   read) is shown meanwhile and asked again after [`TITLE_RETRY`].
//!   `title` is null until it is known. Listing fails: `error` says why,
//!   with no servers.
//! - Devices: the desktop app's device hub (`expo-device-hub`), from its
//!   record `devices/hub.json` in the app's folder
//!   (`GENTLE_SHELL_GPUI_DATA_DIR`, else the system's data folder +
//!   `gentle-shell-gpui`), with the simulators and emulators running on it
//!   (`GET /api/devices?booted=1` within [`DEVICES_DEADLINE`]; no physical
//!   device, and only ids the gateway can pin the hub's page to,
//!   `gateway::device_id`): the phone opens the hub only pinned to one of
//!   them. It is read in the background ([`hub_devices`]), again once read
//!   [`CACHE_FOR`] ago, and the answer, which never waits for it, has what
//!   was last read: `read` false until first read; `devices` null without a
//!   record, or once `GET /readyz` on its port didn't answer 2xx. `error`
//!   says why listing them failed, or what the hub says it couldn't list
//!   beside those it could. The recorded port is never among the servers,
//!   whether or not a hub answers there: one that comes back would be opened
//!   on no device. With a record that is there but can't be read, any server
//!   may be the hub: as when the servers can't be listed, the machine's
//!   `error` says why, with those last listed.
//! - The gateway's URL: where `tailscale serve status --json` publishes the
//!   gateway on this machine's current MagicDNS name, by the rule the
//!   desktop's previews check reads it by too
//!   ([`pi_rpc::remote::phone_serve::gateway_route`]: the lowest HTTPS port
//!   but 443, phone access's, whose `/` proxies to it, that route the
//!   gateway's alone, HTTPS, not through Funnel, no foreground overlay);
//!   null without one, or with one that isn't safe. Its command publishes
//!   the gateway on that port, else on 8444 or the next one up nothing uses
//!   ([`pi_rpc::remote::phone_serve::gateway_https_port`]); null with a
//!   route that isn't safe, which it wouldn't mend, and when Tailscale
//!   can't be read (what it would replace isn't known), and `error` says so
//!   ([`gateway_part_now`], which `phone-url` says too).
//!   Its key, which the phone opens a preview with
//!   (`/__gentle/open?...&key=<key>`), is the one the gateway running lets in
//!   with, only ever in this answer. While this server's gateway doesn't
//!   run (its port taken, or phone access's), URL, command and key are null
//!   and `error` says why: whatever holds its port would get the key.
//!
//! This machine's entry is `machine` [`THIS`]; phone access adds each
//! other machine of the hub's, as its own server lists itself
//! ([`Previews::entry`], the relay's `previews`), with the hub's id and name
//! for it. What is read is kept for [`CACHE_FOR`], so a phone asking again
//! doesn't probe again; the titles known are put in each answer as it goes.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{Read as _, Write as _};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use pi_rpc::remote::phone_serve::{GatewayRoute, gateway_route};
use serde_json::{Value, json};

use crate::gateway::{each_tag, raw_text_end};
use crate::hub::THIS;

/// How long what was read is answered again.
const CACHE_FOR: Duration = Duration::from_secs(3);

/// How long telling whether a port speaks HTTP may take in all: to
/// connect, ask, and get the start of its answer.
const CLASSIFY_DEADLINE: Duration = Duration::from_secs(2);
/// The most ports told apart at once.
const PROBES_AT_ONCE: usize = 16;
/// How long a page may take to say its title: to connect, ask, and get it.
const TITLE_DEADLINE: Duration = Duration::from_secs(15);
/// The most titles asked at once.
const TITLES_AT_ONCE: usize = 4;
/// How long after a title couldn't be read it is asked again.
const TITLE_RETRY: Duration = Duration::from_secs(60);
/// How much of an answer is read for its title.
const TITLE_WITHIN: usize = 64 * 1024;
/// The longest title kept, in characters.
const TITLE_CHARS: usize = 200;

/// How long the device hub may take to answer `/readyz`.
const READY_DEADLINE: Duration = Duration::from_secs(1);
/// How long the device hub may take for each read of its `/readyz` answer.
const READY_READ: Duration = Duration::from_millis(300);

/// How long the device hub may take to list its running devices (it asks
/// `simctl` and `adb`).
pub(crate) const DEVICES_DEADLINE: Duration = Duration::from_secs(10);
/// Why its running devices aren't known past that.
pub(crate) const DEVICES_LATE: &str = "the device hub took too long to list its devices";
/// The longest device list read.
const DEVICES_WITHIN: usize = 1024 * 1024;

/// How long listing this machine's ports may take.
#[cfg_attr(target_os = "linux", allow(dead_code))]
const LIST_DEADLINE: Duration = Duration::from_secs(10);

/// How long after its servers were last listed that list is still
/// answered, with why, when listing them again fails.
const LISTED_FOR: Duration = Duration::from_secs(60);

/// A TCP listener of this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Listener {
    /// What it is bound to; unspecified for every address.
    address: IpAddr,
    port: u16,
    pid: Option<u32>,
    process: Option<String>,
}

/// What was read, and when.
type Kept<T> = Mutex<Option<(Instant, T)>>;

/// The folders of this machine's sessions, live and saved: where its
/// projects are, asked each time its servers are listed.
pub type Folders = Box<dyn Fn() -> Vec<PathBuf> + Send + Sync>;

/// The key this server's own preview gateway lets in with, while it runs;
/// else why it doesn't. Asked for each answer.
pub type GatewayKey = Box<dyn Fn() -> Result<String, String> + Send + Sync>;

/// What `api/previews` answers, kept for [`CACHE_FOR`].
pub struct Previews {
    /// Phone access's port.
    phone: u16,
    /// The gateway's port.
    gateway: u16,
    /// Its key, while it runs.
    gateway_key: GatewayKey,
    /// Its sessions' folders.
    folders: Folders,
    /// What this machine serves, without its servers' titles.
    this: Kept<Served>,
    /// Its servers as last listed, and when.
    listed: Mutex<Option<(Instant, Listed)>>,
    /// Its servers' titles, as they come.
    titles: Arc<Mutex<Titles>>,
    /// Its device hub's running devices, as they come.
    devices: Arc<Mutex<Devices>>,
    /// The gateway's part, as `tailscale serve` publishes it.
    published: Kept<GatewayPart>,
}

/// What this machine serves: its servers, untitled, its device hub's part,
/// and why its servers couldn't be listed.
#[derive(Clone)]
struct Served {
    listed: Listed,
    devices: Value,
    error: Value,
}

/// This machine's servers, untitled, and which each is, by process.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Listed {
    servers: Vec<Listener>,
    identities: HashMap<u32, Identity>,
}

impl Previews {
    /// For phone access on `phone` and the gateway on `gateway`, which lets
    /// in with `gateway_key` while it runs; the projects in `folders`.
    pub fn new(phone: u16, gateway: u16, gateway_key: GatewayKey, folders: Folders) -> Self {
        Self {
            phone,
            gateway,
            gateway_key,
            folders,
            this: Mutex::default(),
            listed: Mutex::default(),
            titles: Arc::default(),
            devices: Arc::default(),
            published: Mutex::default(),
        }
    }

    /// The answer, this machine named `name`.
    pub fn answer(&self, name: &str) -> Value {
        let mut this = self.entry();
        this["name"] = json!(name);
        json!({
            "gateway": self.gateway(),
            "machines": [this],
        })
    }

    /// The gateway's part, with its key. While it doesn't run, only why: its
    /// published address would reach, key and all, whatever holds its port.
    fn gateway(&self) -> Value {
        let (part, key) = match (self.gateway_key)() {
            Ok(key) => {
                let part = cached(&self.published, || gateway_part_now(self.gateway));
                (part, Some(key))
            }
            Err(why) => (GatewayPart::failed(self.gateway, &why), None),
        };
        let mut part = part.to_json();
        part["key"] = json!(key);
        part
    }

    /// This machine's entry, as `machine` and `name` [`THIS`], kept as
    /// [`Self::answer`] keeps it: what its server answers another machine's
    /// hub (`previews`). Its servers' titles are those known now: none
    /// waits for one; one titled as Maestro's viewer is left out.
    pub fn entry(&self) -> Value {
        let served = cached(&self.this, || self.this_machine());
        let titles = self.titles.lock().unwrap();
        let servers: Vec<Value> = served
            .listed
            .servers
            .iter()
            .filter_map(|listener| {
                let title = titles.title(&key_of(listener));
                if is_maestro_title(title.as_deref()) {
                    return None;
                }
                let identity = listener
                    .pid
                    .and_then(|pid| served.listed.identities.get(&pid))
                    .cloned()
                    .unwrap_or_default();
                Some(json!({
                    "port": listener.port,
                    "title": title,
                    "process": listener.process,
                    "pid": listener.pid,
                    "name": identity.name,
                    "folder": identity.folder,
                    "project": identity.project,
                    "command": identity.command.or_else(|| listener.process.clone()),
                }))
            })
            .collect();
        json!({
            "machine": THIS,
            "name": THIS,
            "servers": servers,
            "devices": served.devices,
            "error": served.error,
        })
    }

    /// This machine's servers, read now (when that fails, why, with those
    /// last listed within [`LISTED_FOR`]), and its device hub's part; the
    /// titles of its servers not known yet, and its devices, asked in the
    /// background.
    fn this_machine(&self) -> Served {
        let own = [self.phone, self.gateway];
        let (hub, listed) = match hub_port() {
            Ok(hub) => {
                let mut excluded = own.to_vec();
                excluded.extend(hub);
                (hub, self.list(&excluded))
            }
            // Any server may be the hub, which would be opened on no device.
            Err(why) => (None, Err(why)),
        };
        let (listed, error) = kept_list(&self.listed, listed, Instant::now());
        Served {
            listed,
            // Nor does the gateway open its own ports for a hub.
            devices: hub.filter(|port| !own.contains(port)).map_or_else(
                || Value::Null,
                |port| hub_devices(&self.devices, port, read_hub),
            ),
            error,
        }
    }

    /// This machine's servers, but on `excluded` ports, read now: those of
    /// its projects, but Maestro's and Engram's, that answer HTTP; their
    /// titles asked in the background. Why they couldn't be read; the titles known are kept
    /// then.
    fn list(&self, excluded: &[u16]) -> Result<Listed, String> {
        let found = candidates(listeners()?, excluded, std::process::id());
        let (found, places) = project_servers(found, &self.folders)?;
        let lines = command_lines(&pids_of(&found));
        // Maestro's servers and Engram's aren't even asked.
        let found: Vec<Listener> = found
            .into_iter()
            .filter(|found| {
                let args = found
                    .pid
                    .and_then(|pid| lines.get(&pid))
                    .map_or(&[][..], Vec::as_slice);
                !is_maestro(args) && !is_engram(found.process.as_deref(), args)
            })
            .collect();
        let listening: HashSet<Key> = found.iter().map(key_of).collect();
        self.titles.lock().unwrap().keep(&listening);
        let servers = http_servers(found);
        want_titles(&self.titles, &servers, fetch_title);
        let identities = identities(&servers, &places, &lines);
        Ok(Listed {
            servers,
            identities,
        })
    }
}

/// What to answer of this machine's servers, `fresh` as read `now`, `last`
/// keeping the last list read: that list, kept, and no error; failed, why,
/// with the last list when read within [`LISTED_FOR`] of `now` (else
/// none).
fn kept_list(
    last: &Mutex<Option<(Instant, Listed)>>,
    fresh: Result<Listed, String>,
    now: Instant,
) -> (Listed, Value) {
    let mut last = last.lock().unwrap();
    match fresh {
        Ok(listed) => {
            *last = Some((now, listed.clone()));
            (listed, Value::Null)
        }
        Err(why) => {
            let recent = last
                .as_ref()
                .filter(|(at, _)| now.saturating_duration_since(*at) < LISTED_FOR)
                .map(|(_, listed)| listed.clone())
                .unwrap_or_default();
            (recent, json!(why))
        }
    }
}

/// What `slot` keeps when read within [`CACHE_FOR`], else what `read` says,
/// kept. Read under its lock: a request meanwhile waits for it.
fn cached<T: Clone>(slot: &Kept<T>, read: impl FnOnce() -> T) -> T {
    let mut slot = slot.lock().unwrap();
    if let Some((at, kept)) = slot.as_ref()
        && at.elapsed() < CACHE_FOR
    {
        return kept.clone();
    }
    let fresh = read();
    *slot = Some((Instant::now(), fresh.clone()));
    fresh
}

/// The gateway's part of the answer (but its key), for this crate's
/// callers: its port, its URL when published, and the command that
/// publishes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GatewayPart {
    pub(crate) port: u16,
    /// `https://<host>:<port>`, where `tailscale serve` publishes it.
    pub(crate) url: Option<String>,
    /// The `tailscale serve` command that publishes it: on the HTTPS port
    /// it is published on, else on one nothing uses
    /// ([`pi_rpc::remote::phone_serve::gateway_https_port`]). None with an
    /// `error`.
    pub(crate) command: Option<String>,
    /// Why previews can't open through it, nor would publishing it do.
    pub(crate) error: Option<String>,
}

/// Why previews don't open by a route to the gateway that isn't safe
/// ([`GatewayRoute::Unsafe`]), and what to do.
const UNSAFE_ROUTE: &str = "Tailscale Serve reaches the preview gateway by a route that isn't its \
     alone over private HTTPS (another path on its port, plain HTTP, Funnel or a foreground \
     `tailscale serve`), or its configuration can't be read. Look for it in `tailscale serve \
     status`, turn it off (`tailscale serve --https=<port> off`)";

impl GatewayPart {
    /// For the gateway on `gateway`, which opens nothing, for `why`.
    fn failed(gateway: u16, why: &str) -> Self {
        Self {
            port: gateway,
            url: None,
            command: None,
            error: Some(why.to_string()),
        }
    }

    /// For the gateway on `gateway`, where `route` says it is published.
    fn new(gateway: u16, route: &GatewayRoute) -> Self {
        Self {
            port: gateway,
            url: route.url(),
            command: route.command(gateway),
            error: matches!(route, GatewayRoute::Unsafe).then(|| UNSAFE_ROUTE.to_string()),
        }
    }

    /// As the answer says it: `{port, url, command, error}`.
    fn to_json(&self) -> Value {
        json!({"port": self.port, "url": self.url, "command": self.command, "error": self.error})
    }
}

/// The gateway's part of the answer: its port, its URL when published, and
/// the command that publishes it.
#[cfg(test)]
fn gateway_json(gateway: u16, route: &GatewayRoute) -> Value {
    GatewayPart::new(gateway, route).to_json()
}

/// The gateway's part for the gateway on `gateway`, as `tailscale serve`
/// publishes it now: what `api/previews` and `phone-url` say. When that
/// can't be read, why and what to check, with no command: it could replace
/// what already uses its port.
pub(crate) fn gateway_part_now(gateway: u16) -> GatewayPart {
    match published_gateway(gateway) {
        Ok(route) => GatewayPart::new(gateway, &route),
        Err(error) => GatewayPart::failed(
            gateway,
            &format!(
                "what Tailscale Serve publishes on this machine can't be read ({error:#}), so \
                 neither their address nor a free HTTPS port for them is known. Check Tailscale \
                 (`tailscale status`, `tailscale serve status`)"
            ),
        ),
    }
}

/// Where `tailscale serve` publishes the gateway on `gateway` now, on this
/// machine's current MagicDNS name (`tailscale status`), read by the rule
/// the desktop's previews row shares ([`gateway_route`]); without that name
/// nowhere, to publish on a port nothing uses. Why, when Tailscale doesn't
/// say: whatever it publishes, and on which ports, isn't known.
fn published_gateway(gateway: u16) -> Result<GatewayRoute> {
    let tailscale = crate::tailnet::Tailscale::find()
        .map_err(|_| anyhow!("its tailscale CLI was not found"))?;
    let host = tailscale.status()?.name.unwrap_or_default();
    Ok(gateway_route(&tailscale.serve_status()?, gateway, &host))
}

/// The port of the device hub's record `hub.json` (`{"port","pid"}`).
fn recorded_port(record: &str) -> Option<u16> {
    let record = serde_json::from_str::<Value>(record).ok()?;
    u16::try_from(record["port"].as_u64()?)
        .ok()
        .filter(|port| *port > 0)
}

/// The port the desktop app last started its device hub on, by its record:
/// what the gateway opens as the hub, and never as a server, whether or not
/// a hub answers there. None without a record; why it can't be told, when
/// there is one that can't be read: any port may be the hub's then.
pub(crate) fn hub_port() -> Result<Option<u16>, String> {
    match app_data_dir() {
        Some(dir) => hub_port_in(&dir),
        None => Ok(None),
    }
}

/// [`hub_port`] of the app whose folder is `dir`.
fn hub_port_in(dir: &Path) -> Result<Option<u16>, String> {
    let unreadable = |why: &str| format!("the device hub's record can't be read: {why}");
    match std::fs::read_to_string(dir.join("devices").join("hub.json")) {
        Ok(record) => recorded_port(&record)
            .map(Some)
            .ok_or_else(|| unreadable("it names no port")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(unreadable(&error.to_string())),
    }
}

/// Whether the device hub on `port` answers `GET /readyz` with 2xx.
fn hub_ready(port: u16) -> bool {
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let Ok(mut stream) = TcpStream::connect_timeout(&address, READY_DEADLINE) else {
        return false;
    };
    let _ = stream.set_write_timeout(Some(READY_DEADLINE));
    let request = format!("GET /readyz HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\n\r\n");
    if stream.write_all(request.as_bytes()).is_err() {
        return false;
    }
    let deadline = Instant::now() + READY_DEADLINE;
    let (answer, _) = read_until(&mut stream, deadline, READY_READ, |answer| {
        answer.contains(&b'\n')
    });
    status_of(&answer).is_some_and(|status| (200..300).contains(&status))
}

/// The devices running on a device hub, and what it couldn't list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Running {
    booted: Vec<Value>,
    error: Option<String>,
}

impl Running {
    /// Whether device `id` is among them; not there, why it may still run,
    /// when some couldn't be listed.
    pub(crate) fn runs(self, id: &str) -> Result<bool, String> {
        match (self.booted.iter().any(|on| on["id"] == id), self.error) {
            (false, Some(why)) => Err(why),
            (runs, _) => Ok(runs),
        }
    }
}

/// The device hub as read in the background ([`hub_devices`]).
#[derive(Default)]
struct Devices {
    /// The last read: the hub's port, when it ended, and what runs on it;
    /// none when no hub answered there.
    read: Option<(u16, Instant, Option<Running>)>,
    /// Whether a read is under way.
    reading: bool,
}

/// The device hub on `port`'s part of the answer: its port and what
/// `devices` last read running on it, with why some couldn't be listed;
/// `read` false until read, null when no hub answered. Read again with
/// `fetch` in the background, one read at a time, when not read within
/// [`CACHE_FOR`]: the answer never waits for it.
fn hub_devices(
    devices: &Arc<Mutex<Devices>>,
    port: u16,
    fetch: fn(u16) -> Option<Running>,
) -> Value {
    let mut kept = devices.lock().unwrap();
    let known = kept.read.as_ref().filter(|(read_on, ..)| *read_on == port);
    let fresh = known.is_some_and(|(_, at, _)| at.elapsed() < CACHE_FOR);
    let part = |running: Running, read: bool| json!({"port": port, "booted": running.booted, "read": read, "error": running.error});
    let answer = match known {
        Some((_, _, Some(running))) => part(running.clone(), true),
        Some((_, _, None)) => Value::Null,
        None => part(Running::default(), false),
    };
    if !fresh && !kept.reading {
        let devices = devices.clone();
        let reader = std::thread::Builder::new()
            .name("preview-devices".into())
            .spawn(move || {
                let said = fetch(port);
                let mut kept = devices.lock().unwrap();
                kept.read = Some((port, Instant::now(), said));
                kept.reading = false;
            });
        kept.reading = reader.is_ok();
    }
    answer
}

/// What runs on the device hub on `port`, or why that couldn't be listed;
/// none when no hub is ready there.
fn read_hub(port: u16) -> Option<Running> {
    hub_ready(port).then(|| {
        running_devices(port).unwrap_or_else(|why| Running {
            booted: Vec::new(),
            error: Some(why),
        })
    })
}

/// The devices running on the device hub on `port` of this machine, as it
/// lists them within [`DEVICES_DEADLINE`].
fn running_devices(port: u16) -> Result<Running, String> {
    let silent = |_| DEVICES_SILENT.to_string();
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut stream = TcpStream::connect_timeout(&address, READY_DEADLINE).map_err(silent)?;
    let _ = stream.set_write_timeout(Some(READY_DEADLINE));
    let mut answer = Until {
        stream: stream.try_clone().map_err(silent)?,
        deadline: Instant::now() + DEVICES_DEADLINE,
    };
    ask_devices(port, &mut answer, &mut stream)
}

/// Why nothing is known of the hub's devices when it says nothing.
const DEVICES_SILENT: &str = "the device hub did not answer";

/// Ask the device hub on `port`, reached by `answer` and `asked`, for the
/// devices running on it. The caller bounds its time: a read that fails is
/// taken as past it.
pub(crate) fn ask_devices(
    port: u16,
    answer: &mut impl std::io::Read,
    asked: &mut impl std::io::Write,
) -> Result<Running, String> {
    let request = format!("GET /api/devices?booted=1 HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\n\r\n");
    asked
        .write_all(request.as_bytes())
        .map_err(|_| DEVICES_SILENT.to_string())?;
    // HTTP/1.0: the answer ends when the hub closes.
    let mut said = Vec::new();
    answer
        .take(DEVICES_WITHIN as u64)
        .read_to_end(&mut said)
        .map_err(|_| DEVICES_LATE.to_string())?;
    match status_of(&said) {
        None => return Err(DEVICES_SILENT.into()),
        Some(status) if !(200..300).contains(&status) => {
            return Err(format!("the device hub answered {status} for its devices"));
        }
        Some(_) => {}
    }
    let (_, body) = split_answer(&said).ok_or(DEVICES_SILENT)?;
    booted_devices(body)
}

/// A stream read until `deadline`, all its reads together.
struct Until {
    stream: TcpStream,
    deadline: Instant,
}

impl std::io::Read for Until {
    fn read(&mut self, into: &mut [u8]) -> std::io::Result<usize> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        self.stream.set_read_timeout(Some(left))?;
        self.stream.read(into)
    }
}

/// Of the device hub's list
/// (`{"simulators":[…],"emulators":[…],"errors":[{"message":"…"}]}`), the
/// devices running, as listed: no physical device, and only ids the gateway
/// can pin the hub's page to; each unnamed one named by its id. What it says
/// it couldn't list goes with them, each message once.
fn booted_devices(list: &[u8]) -> Result<Running, String> {
    let list = serde_json::from_slice::<Value>(list)
        .ok()
        .filter(Value::is_object)
        .ok_or_else(|| "the device hub's list is unreadable".to_string())?;
    let mut booted = Vec::new();
    for (key, platform) in [("simulators", "ios"), ("emulators", "android")] {
        for device in list[key].as_array().into_iter().flatten() {
            if device["booted"] != true || device["physical"] == true {
                continue;
            }
            let Some(id) = device["id"]
                .as_str()
                .filter(|id| crate::gateway::device_id(id))
            else {
                continue;
            };
            let name = device["name"]
                .as_str()
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .unwrap_or(id);
            booted.push(json!({"id": id, "name": name, "platform": platform}));
        }
    }
    let mut errors: Vec<&str> = Vec::new();
    for error in list["errors"].as_array().into_iter().flatten() {
        let message = error.as_str().or_else(|| error["message"].as_str());
        if let Some(message) = message.map(str::trim)
            && !message.is_empty()
            && !errors.contains(&message)
        {
            errors.push(message);
        }
    }
    let error = (!errors.is_empty()).then(|| errors.join("; "));
    Ok(Running { booted, error })
}

/// The status of an HTTP answer's first line.
fn status_of(answer: &[u8]) -> Option<u16> {
    let rest = answer.strip_prefix(b"HTTP/")?;
    let at = rest.iter().position(|byte| *byte == b' ')? + 1;
    let code = rest.get(at..at + 3)?;
    let after = rest.get(at + 3).copied();
    if !code.iter().all(u8::is_ascii_digit) || after.is_some_and(|byte| byte.is_ascii_digit()) {
        return None;
    }
    after?;
    std::str::from_utf8(code).ok()?.parse().ok()
}

/// What `stream` sends until `enough` says so, it closes, [`TITLE_WITHIN`]
/// bytes came, or `deadline`; each read within `each`. Whether it came
/// whole: not cut by `deadline`, a read's time or a failed read.
fn read_until(
    stream: &mut TcpStream,
    deadline: Instant,
    each: Duration,
    enough: impl Fn(&[u8]) -> bool,
) -> (Vec<u8>, bool) {
    let mut answer = Vec::new();
    let mut chunk = [0u8; 8192];
    while answer.len() < TITLE_WITHIN && !enough(&answer) {
        let Some(left) = deadline
            .checked_duration_since(Instant::now())
            .filter(|left| !left.is_zero())
        else {
            return (answer, false);
        };
        if stream.set_read_timeout(Some(left.min(each))).is_err() {
            return (answer, false);
        }
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => answer.extend_from_slice(&chunk[..read]),
            Err(_) => return (answer, false),
        }
    }
    (answer, true)
}

/// A stream to the first of `addresses` that takes it, connected and its
/// writes timed by `deadline`.
fn connect(addresses: &[SocketAddr], deadline: Instant) -> Option<TcpStream> {
    addresses.iter().find_map(|address| {
        let left = deadline
            .checked_duration_since(Instant::now())
            .filter(|left| !left.is_zero())?;
        let stream = TcpStream::connect_timeout(address, left).ok()?;
        stream.set_write_timeout(Some(left)).ok()?;
        Some(stream)
    })
}

/// The desktop app's folder: `GENTLE_SHELL_GPUI_DATA_DIR`, else the
/// system's data folder + `gentle-shell-gpui` (as the app's `data_dir.rs`).
fn app_data_dir() -> Option<PathBuf> {
    let var = |name| std::env::var_os(name).filter(|value| !value.is_empty());
    let system = if cfg!(windows) {
        System::Windows(var("APPDATA").map(PathBuf::from))
    } else if cfg!(target_os = "macos") {
        System::MacOs
    } else {
        System::Unix(var("XDG_DATA_HOME").map(PathBuf::from))
    };
    data_dir(
        var("GENTLE_SHELL_GPUI_DATA_DIR").map(PathBuf::from),
        system,
        crate::paths::home(),
    )
}

/// The system, and its own data folder variable.
#[derive(Debug, Clone)]
enum System {
    MacOs,
    /// `%APPDATA%`.
    Windows(Option<PathBuf>),
    /// `$XDG_DATA_HOME`.
    Unix(Option<PathBuf>),
}

/// The desktop app's folder: `explicit`, else in `system`'s data folder.
fn data_dir(explicit: Option<PathBuf>, system: System, home: Option<PathBuf>) -> Option<PathBuf> {
    if let Some(dir) = explicit {
        return Some(dir);
    }
    let name = "gentle-shell-gpui";
    Some(match system {
        System::MacOs => home?.join("Library/Application Support").join(name),
        System::Windows(roaming) => roaming
            .or_else(|| home.map(|home| home.join("AppData").join("Roaming")))?
            .join(name),
        System::Unix(xdg) => match xdg.filter(|dir| dir.is_absolute()) {
            Some(dir) => dir.join(name),
            None => home?.join(".local/share").join(name),
        },
    })
}

/// Of `found`, the listeners a preview may be: where the gateway reaches
/// them, not on an `excluded` port nor of process `own`; one per port,
/// by port: the one the gateway reaches there ([`reached_first`]), as it
/// is (its process, or none known), the first listed of those alike.
fn candidates(found: Vec<Listener>, excluded: &[u16], own: u32) -> Vec<Listener> {
    use std::collections::btree_map::Entry;
    let mut by_port: std::collections::BTreeMap<u16, Listener> = Default::default();
    for listener in found {
        if reached_first(listener.address).is_none()
            || excluded.contains(&listener.port)
            || listener.pid == Some(own)
        {
            continue;
        }
        match by_port.entry(listener.port) {
            Entry::Vacant(entry) => {
                entry.insert(listener);
            }
            Entry::Occupied(mut entry) => {
                if reached_first(listener.address) < reached_first(entry.get().address) {
                    entry.insert(listener);
                }
            }
        }
    }
    by_port.into_values().collect()
}

/// In which order the gateway reaches the listeners of one port bound to
/// `address`, as it dials 127.0.0.1, then ::1 (`tcp::connect_loopback`):
/// one on 127.0.0.1, on every IPv4 address, on every address, on ::1; none
/// on any other, another loopback one (127.0.0.2) included: it never does.
fn reached_first(address: IpAddr) -> Option<u8> {
    match address.to_canonical() {
        IpAddr::V4(v4) if v4 == Ipv4Addr::LOCALHOST => Some(0),
        IpAddr::V4(v4) if v4.is_unspecified() => Some(1),
        IpAddr::V6(v6) if v6.is_unspecified() => Some(2),
        IpAddr::V6(v6) if v6 == Ipv6Addr::LOCALHOST => Some(3),
        _ => None,
    }
}

/// Where `listener` is asked (told HTTP, its title read): at its own
/// address; on every address, at loopback's as the gateway reaches it
/// (127.0.0.1, then ::1).
fn addresses(listener: &Listener) -> Vec<SocketAddr> {
    let port = listener.port;
    match listener.address.to_canonical() {
        address if address.is_unspecified() => vec![
            SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
            SocketAddr::from((Ipv6Addr::LOCALHOST, port)),
        ],
        address => vec![SocketAddr::new(address, port)],
    }
}

/// Where a process works: its folder and its project, resolved.
type Place = (PathBuf, PathBuf);

/// Of `candidates`, those of a project in `folders` ([`in_projects`]), and
/// where each of their processes works; why not, when their folders
/// couldn't be read at all.
#[cfg(not(windows))]
fn project_servers(
    candidates: Vec<Listener>,
    folders: &Folders,
) -> Result<(Vec<Listener>, HashMap<u32, Place>), String> {
    let roots = project_roots(folders());
    if roots.is_empty() || candidates.is_empty() {
        return Ok((Vec::new(), HashMap::new()));
    }
    let cwds = process_cwds(&pids_of(&candidates))?;
    let kept = in_projects(candidates, &roots, &cwds);
    let places = pids_of(&kept)
        .into_iter()
        .filter_map(|pid| Some((pid, project_of(cwds.get(&pid)?, &roots)?)))
        .collect();
    Ok((kept, places))
}

/// Windows can't say which folder a process works in: every candidate,
/// working nowhere known.
#[cfg(windows)]
fn project_servers(
    candidates: Vec<Listener>,
    _folders: &Folders,
) -> Result<(Vec<Listener>, HashMap<u32, Place>), String> {
    Ok((candidates, HashMap::new()))
}

/// The projects of session folders `folders` ([`project_root`]), once each.
#[cfg_attr(windows, allow(dead_code))]
fn project_roots(folders: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = folders.iter().filter_map(|f| project_root(f)).collect();
    roots.sort();
    roots.dedup();
    roots
}

/// The project of session folder `folder`: the nearest folder, from it up,
/// holding `.git` (a repository's, or a worktree's file), else the folder
/// itself; resolved (its links followed). None when it isn't an absolute
/// path to a folder that resolves.
#[cfg_attr(windows, allow(dead_code))]
fn project_root(folder: &Path) -> Option<PathBuf> {
    if !folder.is_absolute() {
        return None;
    }
    let folder = dunce::canonicalize(folder)
        .ok()
        .filter(|dir| dir.is_dir())?;
    let root = folder
        .ancestors()
        .find(|dir| dir.join(".git").exists())
        .unwrap_or(&folder);
    Some(root.to_path_buf())
}

/// Whether folder `dir`, resolved, is one of `roots` (resolved) or below
/// one, whole components only: `/a/app/web` is in `/a/app`, `/a/application`
/// isn't. A folder that doesn't resolve is in none.
#[cfg_attr(windows, allow(dead_code))]
fn inside(dir: &Path, roots: &[PathBuf]) -> bool {
    project_of(dir, roots).is_some()
}

/// Folder `dir`, resolved, and the nearest of `roots` it is in
/// ([`inside`]): the innermost, when they nest.
#[cfg_attr(windows, allow(dead_code))]
fn project_of(dir: &Path, roots: &[PathBuf]) -> Option<Place> {
    let dir = dunce::canonicalize(dir).ok()?;
    let root = roots
        .iter()
        .filter(|root| dir.starts_with(root))
        .max_by_key(|root| root.components().count())?
        .clone();
    Some((dir, root))
}

/// Of `candidates`, those whose process works, as `cwds` says, in one of
/// `roots` ([`inside`]); one without a process, or whose folder `cwds`
/// doesn't say, is left out.
#[cfg_attr(windows, allow(dead_code))]
fn in_projects(
    candidates: Vec<Listener>,
    roots: &[PathBuf],
    cwds: &HashMap<u32, PathBuf>,
) -> Vec<Listener> {
    candidates
        .into_iter()
        .filter(|found| {
            found
                .pid
                .and_then(|pid| cwds.get(&pid))
                .is_some_and(|cwd| inside(cwd, roots))
        })
        .collect()
}

/// The folders processes `pids` work in: one `lsof` for them all. Those
/// it can't read (gone, another user's) are left out; why none could be,
/// when `lsof` didn't run or didn't end within [`LIST_DEADLINE`].
#[cfg(all(unix, not(target_os = "linux")))]
fn process_cwds(pids: &[u32]) -> Result<HashMap<u32, PathBuf>, String> {
    if pids.is_empty() {
        return Ok(HashMap::new());
    }
    let program = pi_rpc::find_program("lsof").unwrap_or_else(|| PathBuf::from("/usr/sbin/lsof"));
    let list = pids
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let mut command = pi_rpc::command(&program);
    command
        .args(["-a", "-p", &list, "-d", "cwd", "-Fpn"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    // It fails when one of them can't be read: what it printed says.
    pi_rpc::output_within(&mut command, LIST_DEADLINE)
        .map(|(_, out)| parse_lsof_cwd(&out))
        .ok_or_else(|| "lsof could not say which folder each server works in".to_string())
}

/// The folders processes `pids` work in: `/proc/<pid>/cwd`. Those it
/// can't read (gone, another user's, deleted) are left out.
#[cfg(target_os = "linux")]
fn process_cwds(pids: &[u32]) -> Result<HashMap<u32, PathBuf>, String> {
    Ok(pids
        .iter()
        .filter_map(|pid| Some((*pid, pi_rpc::process_cwd(*pid)?)))
        .collect())
}

#[cfg(not(any(unix, windows)))]
fn process_cwds(_pids: &[u32]) -> Result<HashMap<u32, PathBuf>, String> {
    Ok(HashMap::new())
}

/// The folders `lsof -a -p <pids> -d cwd -Fpn` prints: `p<pid>`, then
/// `fcwd` and `n<folder>`, per process; only absolute folders.
#[cfg_attr(any(not(unix), target_os = "linux"), allow(dead_code))]
fn parse_lsof_cwd(out: &str) -> HashMap<u32, PathBuf> {
    let mut pid = None;
    let mut cwds = HashMap::new();
    for line in out.lines() {
        if let Some(value) = line.strip_prefix('p') {
            pid = value.parse::<u32>().ok();
        } else if let (Some(path), Some(pid)) = (line.strip_prefix('n'), pid)
            && Path::new(path).is_absolute()
        {
            cwds.entry(pid).or_insert_with(|| PathBuf::from(path));
        }
    }
    cwds
}

/// The command lines of processes `pids`, their words: one `ps` for them
/// all. Those it can't read (gone) are left out.
#[cfg(all(unix, not(target_os = "linux")))]
fn command_lines(pids: &[u32]) -> HashMap<u32, Vec<String>> {
    if pids.is_empty() {
        return HashMap::new();
    }
    let program = pi_rpc::find_program("ps").unwrap_or_else(|| PathBuf::from("/bin/ps"));
    let list = pids
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let mut command = pi_rpc::command(&program);
    // `-ww`: whole lines, whatever `COLUMNS` says.
    command
        .args(["-ww", "-o", "pid=,command=", "-p", &list])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    // It fails when one of them is gone: what it printed says.
    pi_rpc::output_within(&mut command, LIST_DEADLINE)
        .map(|(_, out)| parse_ps(&out))
        .unwrap_or_default()
}

/// The command lines of processes `pids`, their arguments:
/// `/proc/<pid>/cmdline`. Those it can't read are left out.
#[cfg(target_os = "linux")]
fn command_lines(pids: &[u32]) -> HashMap<u32, Vec<String>> {
    pids.iter()
        .filter_map(|pid| {
            let line = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
            let args = parse_cmdline(&line);
            (!args.is_empty()).then_some((*pid, args))
        })
        .collect()
}

/// Windows can't say a process's command line here: none (its `command`
/// is its process's name).
#[cfg(not(unix))]
fn command_lines(_pids: &[u32]) -> HashMap<u32, Vec<String>> {
    HashMap::new()
}

/// The command lines `ps -o pid=,command=` prints, a process a line: its
/// words ([`words_of`]).
#[cfg_attr(any(not(unix), target_os = "linux"), allow(dead_code))]
fn parse_ps(out: &str) -> HashMap<u32, Vec<String>> {
    out.lines()
        .filter_map(|line| {
            let (pid, line) = line.trim().split_once(char::is_whitespace)?;
            let args = words_of(line);
            (!args.is_empty()).then_some((pid.parse().ok()?, args))
        })
        .collect()
}

/// The longest path looked for in a command line, in bytes (`PATH_MAX`).
const PATH_WITHIN: usize = 1024;

/// The words of a command line whose arguments `ps` joined with spaces: a
/// path that is no file up to its first space is taken with the words after
/// it, up to where it is one (`/Users/me/My App/vite`), else left cut. Up to
/// the next one that starts a path only, so each is tried once.
fn words_of(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut rest = line.trim();
    while !rest.is_empty() {
        let mut ends = rest
            .match_indices(char::is_whitespace)
            .map(|(end, _)| end)
            .chain([rest.len()]);
        let first = ends.next().unwrap_or(rest.len());
        let end = if rest.starts_with('/') && !Path::new(&rest[..first]).is_file() {
            let until = rest.find(" /").unwrap_or(rest.len()).min(PATH_WITHIN);
            ends.take_while(|end| *end <= until)
                .find(|end| Path::new(&rest[..*end]).is_file())
                .unwrap_or(first)
        } else {
            first
        };
        words.push(rest[..end].to_string());
        rest = rest[end..].trim_start();
    }
    words
}

/// The arguments of a `/proc/<pid>/cmdline`: NUL-separated, none empty.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_cmdline(line: &[u8]) -> Vec<String> {
    line.split(|byte| *byte == 0)
        .filter(|arg| !arg.is_empty())
        .map(|arg| String::from_utf8_lossy(arg).into_owned())
        .collect()
}

/// Whether a command line is Maestro's (its viewer, its Studio): it names
/// Maestro, in any case (a Java class path, say).
fn is_maestro(args: &[String]) -> bool {
    args.iter()
        .any(|arg| arg.to_ascii_lowercase().contains("maestro"))
}

/// Whether a server is Engram's, the memory: its own program is `engram`
/// (`engram.exe`), by its file's name, as its process's name `process`
/// says, else its command line's first word. A project, a folder or an argument named engram isn't.
fn is_engram(process: Option<&str>, args: &[String]) -> bool {
    process
        .or(args.first().map(String::as_str))
        .is_some_and(|program| program_name(program).eq_ignore_ascii_case("engram"))
}

/// Whether a page's title is Maestro's viewer's.
fn is_maestro_title(title: Option<&str>) -> bool {
    title.is_some_and(|title| title.trim().eq_ignore_ascii_case("Maestro Viewer"))
}

/// The longest command, in characters.
const COMMAND_CHARS: usize = 80;

/// The interpreters whose script tells a server apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Interpreter {
    Node,
    Bun,
    Deno,
    Python,
}

impl Interpreter {
    /// Whether option `word` of this interpreter's (or of its `run`) takes
    /// the word after it as its value (`node -r dotenv/config`, `deno run
    /// --config deno.json`); not one written `--option=value`.
    fn takes_value(self, word: &str) -> bool {
        let options: &[&str] = match self {
            Self::Node => &[
                "-r",
                "--require",
                "--import",
                "--loader",
                "--experimental-loader",
                "-C",
                "--conditions",
                "--env-file",
                "--env-file-if-exists",
                "--title",
                "--input-type",
                "--inspect-port",
                "--debug-port",
                "--watch-path",
                "--redirect-warnings",
                "--disable-warning",
                "--diagnostic-dir",
                "--report-dir",
                "--icu-data-dir",
                "--openssl-config",
            ],
            Self::Bun => &[
                "-r",
                "--preload",
                "--cwd",
                "-c",
                "--config",
                "--env-file",
                "--tsconfig-override",
                "-d",
                "--define",
                "-l",
                "--loader",
                "--main-fields",
                "--extension-order",
                "--jsx-factory",
                "--jsx-fragment",
                "--jsx-import-source",
                "--jsx-runtime",
                "--conditions",
                "--port",
                "-F",
                "--filter",
                "--shell",
            ],
            Self::Deno => &[
                "-c",
                "--config",
                "--import-map",
                "--lock",
                "--cert",
                "--location",
                "--seed",
                "-L",
                "--log-level",
                "--ext",
            ],
            Self::Python => &["-W", "-X", "--check-hash-based-pycs"],
        };
        options.contains(&word)
    }

    /// Whether option `word` gives this interpreter the code to run, so it
    /// runs no script (`node -e`, `python -c`).
    fn runs_inline(self, word: &str) -> bool {
        match self {
            Self::Node | Self::Bun => matches!(word, "-e" | "--eval" | "-p" | "--print"),
            Self::Deno => false,
            Self::Python => word == "-c",
        }
    }

    /// The interpreter program `name` is (`node`, `python3.12`…), if any.
    fn of(name: &str) -> Option<Self> {
        let name = name.to_ascii_lowercase();
        match name.as_str() {
            "node" | "nodejs" => Some(Self::Node),
            "bun" => Some(Self::Bun),
            "deno" => Some(Self::Deno),
            _ => name
                .strip_prefix("python")
                .is_some_and(|version| version.chars().all(|c| c.is_ascii_digit() || c == '.'))
                .then_some(Self::Python),
        }
    }
}

/// A program's name from how a command line names it: its file's, without
/// `.exe`.
fn program_name(word: &str) -> String {
    let name = word.rsplit(['/', '\\']).next().unwrap_or(word);
    match name.len().checked_sub(4) {
        Some(at) if name.is_char_boundary(at) && name[at..].eq_ignore_ascii_case(".exe") => {
            name[..at].to_string()
        }
        _ => name.to_string(),
    }
}

/// What a server's process runs, short, from its command line `args` and
/// its process's name `process` (`lsof`'s): the title it gave itself, when
/// it renamed itself (`next-server (v16.3.6)`); an interpreter's script's
/// name and the argument after it (`vite`, `next dev`, `http.server
/// 8000`); else its program's name. None without a command line.
fn short_command(args: &[String], process: Option<&str>) -> Option<String> {
    let cut = |text: &str| text.chars().take(COMMAND_CHARS).collect::<String>();
    let first = args
        .first()
        .map(|arg| arg.trim())
        .filter(|arg| !arg.is_empty())?;
    let is_path = |word: &str| word.contains(['/', '\\']);
    // Renamed, on Linux: one argument, its title.
    if first.contains(char::is_whitespace) && !is_path(first) {
        return Some(cut(first));
    }
    let program = program_name(first);
    if let Some(interpreter) = Interpreter::of(&program) {
        return Some(cut(&script(interpreter, &args[1..]).unwrap_or(program)));
    }
    // Renamed, where `ps` says it: its first word no path, and not its
    // process's name (which `lsof` may cut short).
    let renamed = process.is_some_and(|process| {
        let (program, process) = (program.to_lowercase(), process.trim().to_lowercase());
        !process.is_empty() && !program.starts_with(&process) && !process.starts_with(&program)
    });
    if renamed && !is_path(first) {
        return Some(cut(&args.join(" ")));
    }
    Some(cut(&program))
}

/// The script `interpreter` runs from `rest`, its arguments, with the
/// argument after it when that is no option: past the interpreter's
/// options, with the value of each that takes one ([`Interpreter::takes_value`]),
/// and its subcommand (`bun run`, `deno run`); a Python module (`-m
/// http.server`). None when it runs code given inline.
fn script(interpreter: Interpreter, rest: &[String]) -> Option<String> {
    let mut words = rest.iter().map(String::as_str);
    let mut subcommand = matches!(interpreter, Interpreter::Bun | Interpreter::Deno);
    let script = loop {
        let word = words.next()?;
        if interpreter == Interpreter::Python && word == "-m" {
            break words.next()?.to_string();
        }
        if word.starts_with('-') {
            if interpreter.runs_inline(word) {
                return None;
            }
            if interpreter.takes_value(word) {
                words.next()?;
            }
            continue;
        }
        if std::mem::take(&mut subcommand)
            && matches!(word, "run" | "x" | "exec" | "serve" | "task" | "start")
        {
            continue;
        }
        break program_name(word);
    };
    Some(match words.next().filter(|next| !next.starts_with('-')) {
        Some(next) => format!("{script} {next}"),
        None => script,
    })
}

/// The most of a `package.json` read for its name.
const PACKAGE_WITHIN: u64 = 1024 * 1024;

/// What a server working in `folder`, of project `root` (both resolved),
/// is called: the `name` of the nearest `package.json` from `folder` up to
/// `root`; else, or when that has none, `folder` from `root`'s parent
/// (`urbanmate/apps/web`).
fn server_name(folder: &Path, root: &Path) -> Option<String> {
    let package = folder
        .ancestors()
        .take_while(|dir| dir.starts_with(root))
        .map(|dir| dir.join("package.json"))
        .find(|file| file.is_file());
    package.and_then(|file| package_name(&file)).or_else(|| {
        let path = folder.strip_prefix(root.parent().unwrap_or(root)).ok()?;
        let name = path
            .components()
            .map(|part| part.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        (!name.is_empty()).then_some(name)
    })
}

/// The `name` of the `package.json` at `file`, trimmed; none when it has
/// none, or isn't JSON within [`PACKAGE_WITHIN`] bytes.
fn package_name(file: &Path) -> Option<String> {
    let mut text = Vec::new();
    std::fs::File::open(file)
        .ok()?
        .take(PACKAGE_WITHIN)
        .read_to_end(&mut text)
        .ok()?;
    let package = serde_json::from_slice::<Value>(&text).ok()?;
    let name = package["name"].as_str()?.trim();
    (!name.is_empty()).then(|| name.chars().take(TITLE_CHARS).collect())
}

/// What a server's entry says of which it is: `name`, `folder` and
/// `command`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Identity {
    name: Option<String>,
    folder: Option<String>,
    project: Option<String>,
    command: Option<String>,
}

/// Where each of `servers`' processes works, its folder and project, as
/// `places` says, and what it runs, as `lines` says: by process.
fn identities(
    servers: &[Listener],
    places: &HashMap<u32, (PathBuf, PathBuf)>,
    lines: &HashMap<u32, Vec<String>>,
) -> HashMap<u32, Identity> {
    servers
        .iter()
        .filter_map(|server| {
            let pid = server.pid?;
            let place = places.get(&pid);
            let identity = Identity {
                name: place.and_then(|(folder, root)| server_name(folder, root)),
                folder: place.map(|(folder, _)| folder.to_string_lossy().into_owned()),
                project: place.map(|(_, root)| root.to_string_lossy().into_owned()),
                command: lines
                    .get(&pid)
                    .and_then(|args| short_command(args, server.process.as_deref())),
            };
            Some((pid, identity))
        })
        .collect()
}

/// The processes of `listeners`, once each.
fn pids_of(listeners: &[Listener]) -> Vec<u32> {
    let mut pids: Vec<u32> = listeners.iter().filter_map(|found| found.pid).collect();
    pids.sort_unstable();
    pids.dedup();
    pids
}

/// Of `candidates`, those that answer HTTP ([`is_http`]), as listed.
fn http_servers(candidates: Vec<Listener>) -> Vec<Listener> {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let told = Mutex::new(vec![false; candidates.len()]);
    std::thread::scope(|scope| {
        for _ in 0..PROBES_AT_ONCE.min(candidates.len()) {
            scope.spawn(|| {
                loop {
                    let at = next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    let Some(listener) = candidates.get(at) else {
                        return;
                    };
                    let http = is_http(listener);
                    told.lock().unwrap()[at] = http;
                }
            });
        }
    });
    let told = told.into_inner().unwrap();
    candidates
        .into_iter()
        .zip(told)
        .filter_map(|(listener, http)| http.then_some(listener))
        .collect()
}

/// The request that tells whether loopback `port` speaks HTTP: its request
/// line has a word too many, which every HTTP server's own parser refuses
/// with 400 before its app sees it (Node's, so Vite's and Next's, Python's
/// `http.server`, Go's `net/http`, Ruby's WEBrick); JDK's `HttpServer` takes
/// that line, but not the `Content-Length` that follows. It names itself.
fn classifying(port: u16) -> String {
    format!(
        "GET / x HTTP/1.1\r\nHost: localhost:{port}\r\nUser-Agent: gentle-shell-server\r\n\
         Content-Length: x\r\n\r\n"
    )
}

/// The request that tells whether a port speaks HTTP when it answers
/// nothing to [`classifying`] (closes, say, on what it can't parse): a
/// well-formed `GET /`, which its app may see. It names itself.
fn plainly(port: u16) -> String {
    format!("GET / HTTP/1.0\r\nHost: localhost:{port}\r\nUser-Agent: gentle-shell-server\r\n\r\n")
}

/// Whether `listener` speaks HTTP, asked at its [`addresses`]: it answers
/// [`classifying`] with HTTP within [`CLASSIFY_DEADLINE`], or, answering
/// that nothing at all, [`plainly`] within as long.
fn is_http(listener: &Listener) -> bool {
    let told = |request: &str| {
        let deadline = Instant::now() + CLASSIFY_DEADLINE;
        let mut stream = connect(&addresses(listener), deadline)?;
        stream.write_all(request.as_bytes()).ok()?;
        let (answer, _) = read_until(&mut stream, deadline, CLASSIFY_DEADLINE, |answer| {
            speaks_http(answer).is_some()
        });
        Some(answer)
    };
    match told(&classifying(listener.port)) {
        None => false,
        Some(answer) if answer.is_empty() => {
            told(&plainly(listener.port)).is_some_and(|answer| speaks_http(&answer) == Some(true))
        }
        Some(answer) => speaks_http(&answer) == Some(true),
    }
}

/// Whether what a port answered so far says it speaks HTTP: it starts with
/// `HTTP/`; none while it could still.
fn speaks_http(answer: &[u8]) -> Option<bool> {
    let start = &answer[..answer.len().min(b"HTTP/".len())];
    if !b"HTTP/".starts_with(start) {
        return Some(false);
    }
    (start.len() == b"HTTP/".len()).then_some(true)
}

/// The title of `listener`'s page, asked at its [`addresses`] with `GET /`
/// within [`TITLE_DEADLINE`] ([`title_of`]).
fn fetch_title(listener: &Listener) -> Fetched {
    let port = listener.port;
    let deadline = Instant::now() + TITLE_DEADLINE;
    let Some(mut stream) = connect(&addresses(listener), deadline) else {
        return Fetched::ForNow(None);
    };
    let request = format!("GET / HTTP/1.0\r\nHost: localhost:{port}\r\n\r\n");
    if stream.write_all(request.as_bytes()).is_err() {
        return Fetched::ForNow(None);
    }
    let (answer, whole) = read_until(&mut stream, deadline, TITLE_DEADLINE, answered);
    title_of(&answer, whole)
}

/// What asking a page's title says.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Fetched {
    /// Its title for good: kept while its process listens on its port.
    Lasting(String),
    /// What it says for now (none: no title, or it couldn't be read),
    /// asked again after [`TITLE_RETRY`].
    ForNow(Option<String>),
}

/// What `answer` says of its page's title ([`titled`]), `whole` when it
/// wasn't cut short: for good only from a whole 2xx HTML page with one;
/// none for now when it isn't HTTP, was cut short, or is a server's error
/// (5xx: a dev server still starting); else (no title, a redirect, a
/// 404's page) what it says, for now.
fn title_of(answer: &[u8], whole: bool) -> Fetched {
    let Some(title) = titled(answer) else {
        return Fetched::ForNow(None);
    };
    match status_of(answer) {
        _ if !whole => Fetched::ForNow(None),
        None | Some(500..) => Fetched::ForNow(None),
        Some(200..=299) => match title {
            Some(title) => Fetched::Lasting(title),
            None => Fetched::ForNow(None),
        },
        Some(_) => Fetched::ForNow(title),
    }
}

/// A server's process and port: what its title is kept by.
type Key = (Option<u32>, u16);

fn key_of(listener: &Listener) -> Key {
    (listener.pid, listener.port)
}

/// What is known of a server's title.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Title {
    /// Not read yet.
    Pending,
    /// For good ([`Fetched::Lasting`]).
    Kept(String),
    /// For now, as read then ([`Fetched::ForNow`]).
    ForNow(Option<String>, Instant),
}

/// Servers' titles, asked in the background ([`want_titles`]) and kept
/// while their process listens on their port.
#[derive(Default)]
struct Titles {
    by_server: HashMap<Key, Title>,
    /// Those waiting to be asked, in order, each with its asking's number.
    waiting: VecDeque<(u64, Listener)>,
    /// Those waiting or being asked, and by which asking: another one's
    /// answer (its port closed and open again meanwhile) is dropped.
    queued: HashMap<Key, u64>,
    /// The next asking's number.
    next: u64,
    /// The threads asking.
    asking: usize,
}

impl Titles {
    /// Forget every server but those `listening`.
    fn keep(&mut self, listening: &HashSet<Key>) {
        self.by_server.retain(|key, _| listening.contains(key));
        self.waiting
            .retain(|(_, listener)| listening.contains(&key_of(listener)));
        self.queued.retain(|key, _| listening.contains(key));
    }

    /// `key`'s title, when known (for now too: while asked again).
    fn title(&self, key: &Key) -> Option<String> {
        match self.by_server.get(key) {
            Some(Title::Kept(title)) => Some(title.clone()),
            Some(Title::ForNow(title, _)) => title.clone(),
            _ => None,
        }
    }
}

/// Ask, with `fetch`, in the background, the titles of `servers` neither
/// kept, being asked, nor read for now within [`TITLE_RETRY`]; at most
/// [`TITLES_AT_ONCE`] at once.
fn want_titles(titles: &Arc<Mutex<Titles>>, servers: &[Listener], fetch: fn(&Listener) -> Fetched) {
    let mut kept = titles.lock().unwrap();
    for listener in servers {
        let key = key_of(listener);
        if kept.queued.contains_key(&key) {
            continue;
        }
        let ask = match kept.by_server.get(&key) {
            None => true,
            Some(Title::ForNow(_, at)) => at.elapsed() >= TITLE_RETRY,
            Some(Title::Pending | Title::Kept(_)) => false,
        };
        if ask {
            kept.by_server.entry(key).or_insert(Title::Pending);
            let asking = kept.next;
            kept.next += 1;
            kept.queued.insert(key, asking);
            kept.waiting.push_back((asking, listener.clone()));
        }
    }
    let more = TITLES_AT_ONCE
        .saturating_sub(kept.asking)
        .min(kept.waiting.len());
    for _ in 0..more {
        let titles = titles.clone();
        let asker = std::thread::Builder::new()
            .name("preview-titles".into())
            .spawn(move || ask_titles(&titles, fetch));
        if asker.is_ok() {
            kept.asking += 1;
        }
    }
}

/// Ask the titles waiting, one at a time, until none is.
fn ask_titles(titles: &Mutex<Titles>, fetch: fn(&Listener) -> Fetched) {
    loop {
        let (asking, listener) = {
            let mut kept = titles.lock().unwrap();
            let Some(next) = kept.waiting.pop_front() else {
                kept.asking -= 1;
                return;
            };
            next
        };
        let fetched = fetch(&listener);
        let key = key_of(&listener);
        let mut kept = titles.lock().unwrap();
        // Kept only while still wanted: not when its server went meanwhile,
        // nor when another took its place.
        if kept.queued.get(&key) != Some(&asking) {
            continue;
        }
        kept.queued.remove(&key);
        if let Some(title) = kept.by_server.get_mut(&key) {
            *title = match fetched {
                Fetched::Lasting(found) => Title::Kept(found),
                Fetched::ForNow(found) => Title::ForNow(found, Instant::now()),
            };
        }
    }
}

/// Whether `answer` says enough: it isn't HTTP, or its head came and it
/// has no body or isn't HTML, or its title ended.
fn answered(answer: &[u8]) -> bool {
    if !b"HTTP/".starts_with(&answer[..answer.len().min(5)]) {
        return true;
    }
    let Some((head, body)) = split_answer(answer) else {
        return false;
    };
    if matches!(status_of(answer), Some(204 | 304)) {
        return true;
    }
    match is_html(head, body) {
        Some(true) => title_element(body).is_some(),
        html => html.is_some(),
    }
}

/// Whether `answer` is HTTP (`None` when not): the trimmed `<title>` of an
/// HTML answer within its first [`TITLE_WITHIN`] bytes, if any.
fn titled(answer: &[u8]) -> Option<Option<String>> {
    let answer = &answer[..answer.len().min(TITLE_WITHIN)];
    if !answer.starts_with(b"HTTP/") {
        return None;
    }
    let Some((head, body)) = split_answer(answer) else {
        return Some(None);
    };
    if is_html(head, body) != Some(true) {
        return Some(None);
    }
    Some(title(body))
}

/// An answer's head (without its blank line) and what came of its body.
fn split_answer(answer: &[u8]) -> Option<(&[u8], &[u8])> {
    let end = find(answer, b"\r\n\r\n")?;
    Some((&answer[..end], &answer[end + 4..]))
}

/// Whether an answer with `head` is an HTML page: its `Content-Type` says
/// so, or, without one, its `body` starts like one; none while it could
/// still.
fn is_html(head: &[u8], body: &[u8]) -> Option<bool> {
    let head = String::from_utf8_lossy(head).to_ascii_lowercase();
    let kind = head
        .split("\r\n")
        .skip(1)
        .find_map(|line| line.strip_prefix("content-type:"));
    if let Some(kind) = kind {
        return Some(kind.contains("html"));
    }
    let start = body.trim_ascii_start().to_ascii_lowercase();
    let pages = [&b"<!doctype html"[..], b"<html"];
    if pages.iter().any(|page| start.starts_with(page)) {
        return Some(true);
    }
    let still = pages.iter().any(|page| page.starts_with(&start));
    (!still).then_some(false)
}

/// What the first `<title>` element in `body` holds, once it ended. What is
/// left open before it (a comment, say) ends the search, so nothing is read
/// again.
fn title_element(body: &[u8]) -> Option<&[u8]> {
    let mut title = None;
    each_tag(body, |tag| {
        let found = !tag.closing && tag.name.eq_ignore_ascii_case(b"title");
        if found {
            title = raw_text_end(body, tag.end, tag.name).map(|end| &body[tag.end..end]);
        }
        !found
    });
    title
}

/// The text of the first `<title>` element in `body` ([`title_element`]),
/// its spaces trimmed and joined, at most [`TITLE_CHARS`] characters; none
/// when empty or cut short.
fn title(body: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(title_element(body)?);
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let text = text
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&");
    let text: String = text.trim().chars().take(TITLE_CHARS).collect();
    (!text.is_empty()).then_some(text)
}

/// Where `needle` first is in `haystack`.
fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// This machine's TCP listeners: `lsof`.
#[cfg(all(unix, not(target_os = "linux")))]
fn listeners() -> Result<Vec<Listener>, String> {
    let program = pi_rpc::find_program("lsof").unwrap_or_else(|| PathBuf::from("/usr/sbin/lsof"));
    let mut command = pi_rpc::command(&program);
    command
        .args(["-nP", "-iTCP", "-sTCP:LISTEN", "-F", "pcn"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    // It fails when nothing listens: what it printed says.
    let (_, out) = pi_rpc::output_within(&mut command, LIST_DEADLINE)
        .ok_or_else(|| "lsof could not list this machine's ports".to_string())?;
    Ok(parse_lsof(&out))
}

/// This machine's TCP listeners: `/proc/net/tcp` and `tcp6`.
#[cfg(target_os = "linux")]
fn listeners() -> Result<Vec<Listener>, String> {
    proc_listeners(Path::new("/proc"))
}

/// This machine's TCP listeners: `netstat`, IPv4 and IPv6.
#[cfg(windows)]
fn listeners() -> Result<Vec<Listener>, String> {
    let mut found = Vec::new();
    let mut listed = false;
    for family in ["TCP", "TCPv6"] {
        let mut command = pi_rpc::command("netstat");
        command
            .args(["-ano", "-p", family])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        if let Some((true, out)) = pi_rpc::output_within(&mut command, LIST_DEADLINE) {
            listed = true;
            found.extend(parse_netstat(&out));
        }
    }
    if listed {
        Ok(found)
    } else {
        Err("netstat could not list this machine's ports".into())
    }
}

#[cfg(not(any(unix, windows)))]
fn listeners() -> Result<Vec<Listener>, String> {
    Err("previews are not found on this system".into())
}

/// The listeners `lsof -nP -iTCP -sTCP:LISTEN -F pcn` prints: `p<pid>` and
/// `c<command>` for a process, then `n<address>:<port>` per listener.
#[cfg_attr(any(not(unix), target_os = "linux"), allow(dead_code))]
fn parse_lsof(out: &str) -> Vec<Listener> {
    let (mut pid, mut process) = (None, None);
    let mut found = Vec::new();
    for line in out.lines() {
        let Some(field) = line.chars().next() else {
            continue;
        };
        let value = &line[field.len_utf8()..];
        match field {
            'p' => {
                pid = value.parse().ok();
                process = None;
            }
            'c' => process = Some(value.to_string()).filter(|name| !name.is_empty()),
            'n' => {
                let Some((host, port)) = value.rsplit_once(':') else {
                    continue;
                };
                let address = match host {
                    "*" => Some(IpAddr::V4(Ipv4Addr::UNSPECIFIED)),
                    host => host
                        .strip_prefix('[')
                        .and_then(|host| host.strip_suffix(']'))
                        .unwrap_or(host)
                        .parse()
                        .ok(),
                };
                if let (Some(address), Ok(port)) = (address, port.parse()) {
                    found.push(Listener {
                        address,
                        port,
                        pid,
                        process: process.clone(),
                    });
                }
            }
            _ => {}
        }
    }
    found
}

/// The listeners in `proc`'s `net/tcp` and `net/tcp6`, with the process
/// that holds each when it can be read.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn proc_listeners(proc: &Path) -> Result<Vec<Listener>, String> {
    let mut found = Vec::new();
    let mut read = false;
    for file in ["net/tcp", "net/tcp6"] {
        if let Ok(text) = std::fs::read_to_string(proc.join(file)) {
            read = true;
            found.extend(parse_proc_net_tcp(&text));
        }
    }
    if !read {
        return Err("could not read this machine's ports in /proc/net/tcp".into());
    }
    let inodes = found.iter().map(|(_, inode)| *inode).collect();
    let owners = socket_owners(proc, &inodes);
    Ok(found
        .into_iter()
        .map(|(socket, inode)| {
            let pid = owners.get(&inode).copied();
            let process = pid
                .and_then(|pid| {
                    std::fs::read_to_string(proc.join(pid.to_string()).join("comm")).ok()
                })
                .map(|name| name.trim().to_string())
                .filter(|name| !name.is_empty());
            Listener {
                address: socket.ip(),
                port: socket.port(),
                pid,
                process,
            }
        })
        .collect())
}

/// The listening sockets (state `0A`) of a `/proc/net/tcp` or `tcp6` table,
/// with their inodes.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_proc_net_tcp(text: &str) -> Vec<(SocketAddr, u64)> {
    text.lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.get(3) != Some(&"0A") {
                return None;
            }
            let (address, port) = fields.get(1)?.split_once(':')?;
            let port = u16::from_str_radix(port, 16).ok()?;
            let inode = fields.get(9)?.parse::<u64>().ok()?;
            Some((SocketAddr::new(proc_address(address)?, port), inode))
        })
        .collect()
}

/// An address as `/proc/net/tcp` prints it: 32-bit words in hex, each in
/// the machine's byte order.
fn proc_address(hex: &str) -> Option<IpAddr> {
    if !hex.is_ascii() {
        return None;
    }
    let mut bytes = Vec::with_capacity(16);
    for word in hex.as_bytes().chunks(8) {
        let word = std::str::from_utf8(word).ok()?;
        if word.len() != 8 {
            return None;
        }
        bytes.extend(u32::from_str_radix(word, 16).ok()?.to_ne_bytes());
    }
    match bytes.len() {
        4 => Some(IpAddr::from(<[u8; 4]>::try_from(bytes).ok()?)),
        16 => Some(IpAddr::from(<[u8; 16]>::try_from(bytes).ok()?)),
        _ => None,
    }
}

/// Which process holds each socket of `inodes`, from `proc`'s
/// `<pid>/fd/*` links (`socket:[<inode>]`); those it can't read are left
/// out.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn socket_owners(proc: &Path, inodes: &HashSet<u64>) -> HashMap<u64, u32> {
    let mut owners = HashMap::new();
    let Ok(processes) = std::fs::read_dir(proc) else {
        return owners;
    };
    for process in processes.flatten() {
        let Some(pid) = process
            .file_name()
            .to_str()
            .and_then(|pid| pid.parse().ok())
        else {
            continue;
        };
        let Ok(fds) = std::fs::read_dir(process.path().join("fd")) else {
            continue;
        };
        for fd in fds.flatten() {
            let Ok(link) = std::fs::read_link(fd.path()) else {
                continue;
            };
            let inode = link
                .to_str()
                .and_then(|link| link.strip_prefix("socket:["))
                .and_then(|link| link.strip_suffix(']'))
                .and_then(|inode| inode.parse::<u64>().ok());
            if let Some(inode) = inode.filter(|inode| inodes.contains(inode)) {
                owners.entry(inode).or_insert(pid);
            }
        }
        if owners.len() == inodes.len() {
            break;
        }
    }
    owners
}

/// The listeners `netstat -ano -p TCP` (or `TCPv6`) prints: its rows whose
/// foreign address has port 0, whatever the state is called in the
/// system's language.
#[cfg_attr(not(windows), allow(dead_code))]
fn parse_netstat(out: &str) -> Vec<Listener> {
    out.lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let [proto, local, foreign, .., pid] = fields.as_slice() else {
                return None;
            };
            if !proto.eq_ignore_ascii_case("tcp") && !proto.eq_ignore_ascii_case("tcpv6") {
                return None;
            }
            if !foreign.ends_with(":0") || fields.len() != 5 {
                return None;
            }
            // A link-local address's zone (`%4`) is no part of it here.
            let local = match local.split_once('%') {
                Some((address, zoned)) => format!("{address}{}", &zoned[zoned.find(']')?..]),
                None => (*local).to_string(),
            };
            let local: SocketAddr = local.parse().ok()?;
            Some(Listener {
                address: local.ip(),
                port: local.port(),
                pid: pid.parse().ok(),
                process: None,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listener(address: &str, port: u16, pid: Option<u32>, process: Option<&str>) -> Listener {
        Listener {
            address: address.parse().unwrap(),
            port,
            pid,
            process: process.map(str::to_string),
        }
    }

    #[test]
    fn lsof_lists_each_process_listeners_by_address() {
        let out = "p678\ncrapportd\nf11\nn*:62034\nf12\nn*:62034\n\
                   p909\ncmoshi-hook\nf8\nn127.0.0.1:24543\n\
                   p1200\ncnode\nf20\nn[::1]:5173\nf21\nn[::]:3000\nf22\nn192.168.1.4:8080\n\
                   p1300\nclocalhost-only\nf3\nnlocalhost:9000\n";
        assert_eq!(
            parse_lsof(out),
            vec![
                listener("0.0.0.0", 62034, Some(678), Some("rapportd")),
                listener("0.0.0.0", 62034, Some(678), Some("rapportd")),
                listener("127.0.0.1", 24543, Some(909), Some("moshi-hook")),
                listener("::1", 5173, Some(1200), Some("node")),
                listener("::", 3000, Some(1200), Some("node")),
                listener("192.168.1.4", 8080, Some(1200), Some("node")),
            ]
        );
        assert_eq!(parse_lsof(""), vec![]);
    }

    #[test]
    fn proc_net_tcp_lists_its_listening_sockets_with_their_inodes() {
        let tcp = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
           0: 0100007F:1435 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 41234 1 0000000000000000 100 0 0 10 0\n\
           1: 00000000:0BB8 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 41235 1 0000000000000000 100 0 0 10 0\n\
           2: 0100007F:1435 0100007F:C350 01 00000000:00000000 00:00000000 00000000  1000        0 41236 1 0000000000000000 20 4 30 10 -1\n";
        assert_eq!(
            parse_proc_net_tcp(tcp),
            vec![
                ("127.0.0.1:5173".parse().unwrap(), 41234),
                ("0.0.0.0:3000".parse().unwrap(), 41235),
            ]
        );
        let tcp6 = "  sl  local_address                         remote_address                        st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
           0: 00000000000000000000000001000000:1F90 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 51000 1 0000000000000000 100 0 0 10 0\n\
           1: 00000000000000000000000000000000:0050 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 51001 1 0000000000000000 100 0 0 10 0\n\
           2: 0000000000000000FFFF00000100007F:2328 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 51002 1 0000000000000000 100 0 0 10 0\n\
           3: bad\n";
        assert_eq!(
            parse_proc_net_tcp(tcp6),
            vec![
                ("[::1]:8080".parse().unwrap(), 51000),
                ("[::]:80".parse().unwrap(), 51001),
                ("[::ffff:127.0.0.1]:9000".parse().unwrap(), 51002),
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_socket_is_owned_by_the_process_whose_fd_links_to_it() {
        let proc = std::env::temp_dir().join(format!("gss-proc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&proc);
        for (pid, links) in [
            ("41", &["socket:[100]", "/dev/null"][..]),
            ("42", &["socket:[200]", "socket:[300]"][..]),
            ("self", &["socket:[100]"][..]),
        ] {
            let fd = proc.join(pid).join("fd");
            std::fs::create_dir_all(&fd).unwrap();
            for (n, link) in links.iter().enumerate() {
                std::os::unix::fs::symlink(link, fd.join(n.to_string())).unwrap();
            }
        }
        std::fs::write(proc.join("42").join("comm"), "node\n").unwrap();
        std::fs::create_dir_all(proc.join("net")).unwrap();
        std::fs::write(
            proc.join("net").join("tcp"),
            "  sl  local_address rem_address   st\n\
               0: 0100007F:1435 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 200 1\n\
               1: 0100007F:1436 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 999 1\n",
        )
        .unwrap();
        let owners = socket_owners(&proc, &HashSet::from([100, 300, 999]));
        let listed = proc_listeners(&proc);
        std::fs::remove_dir_all(&proc).unwrap();
        assert_eq!(owners, HashMap::from([(100, 41), (300, 42)]));
        assert_eq!(
            listed,
            Ok(vec![
                listener("127.0.0.1", 5173, Some(42), Some("node")),
                listener("127.0.0.1", 5174, None, None),
            ])
        );
        assert!(proc_listeners(Path::new("/nonexistent-proc")).is_err());
    }

    #[test]
    fn netstat_lists_rows_with_no_foreign_port_in_any_language() {
        let out = "\r\nActive Connections\r\n\r\n  Proto  Local Address          Foreign Address        State           PID\r\n\
                   \x20 TCP    0.0.0.0:135            0.0.0.0:0              LISTENING       1012\r\n\
                   \x20 TCP    127.0.0.1:5173         0.0.0.0:0              ABHÖREN         4321\r\n\
                   \x20 TCP    127.0.0.1:5173         127.0.0.1:50000        ESTABLISHED     4321\r\n\
                   \x20 TCP    [::1]:3000             [::]:0                 LISTENING       77\r\n\
                   \x20 TCP    [fe80::1%4]:3001       [::]:0                 LISTENING       78\r\n\
                   \x20 TCP    [::]:445               [::]:0                 LISTENING       4\r\n";
        assert_eq!(
            parse_netstat(out),
            vec![
                listener("0.0.0.0", 135, Some(1012), None),
                listener("127.0.0.1", 5173, Some(4321), None),
                listener("::1", 3000, Some(77), None),
                listener("fe80::1", 3001, Some(78), None),
                listener("::", 445, Some(4), None),
            ]
        );
    }

    #[test]
    fn a_preview_is_a_loopback_or_any_address_listener_once_per_port() {
        let found = vec![
            listener("::1", 5173, None, None),
            listener("127.0.0.1", 5173, Some(10), Some("node")),
            listener("0.0.0.0", 3000, Some(11), Some("ruby")),
            listener("::", 3000, Some(11), Some("ruby")),
            // Several processes on one port: the one the gateway reaches
            // (127.0.0.1 first, then ::1), as it is, never another's pid.
            listener("::1", 4001, Some(20), Some("vite")),
            listener("127.0.0.1", 4001, None, None),
            listener("::", 3002, Some(30), Some("node")),
            listener("0.0.0.0", 3002, Some(31), Some("python")),
            listener("::1", 5175, Some(40), Some("bun")),
            listener("::", 5175, Some(41), Some("deno")),
            listener("::ffff:127.0.0.1", 9000, None, None),
            // Loopback too, but the gateway never dials it.
            listener("127.0.0.2", 9001, None, None),
            listener("127.0.0.2", 9002, Some(50), None),
            listener("::1", 9002, Some(51), None),
            listener("192.168.1.4", 8080, Some(12), None),
            listener("100.101.1.2", 8081, Some(12), None),
            listener("127.0.0.1", 47472, Some(13), None),
            listener("127.0.0.1", 47473, Some(13), None),
            listener("127.0.0.1", 51576, Some(14), None),
            listener("127.0.0.1", 4000, Some(99), None),
        ];
        assert_eq!(
            candidates(found, &[47472, 47473, 51576], 99),
            vec![
                listener("0.0.0.0", 3000, Some(11), Some("ruby")),
                listener("0.0.0.0", 3002, Some(31), Some("python")),
                listener("127.0.0.1", 4001, None, None),
                listener("127.0.0.1", 5173, Some(10), Some("node")),
                listener("::", 5175, Some(41), Some("deno")),
                listener("::ffff:127.0.0.1", 9000, None, None),
                listener("::1", 9002, Some(51), None),
            ]
        );
    }

    /// Unix's paths, which Windows takes for relative ones.
    #[cfg(unix)]
    #[test]
    fn lsof_says_each_process_s_working_folder() {
        // As `lsof -a -p 67560,1,73590 -d cwd -Fpn` printed it on macOS:
        // pid 1 is another user's, so it isn't there.
        let out = "p67560\nfcwd\nn/private/tmp\n\
                   p73590\nfcwd\nn/Users/me/Projects/my app\n\
                   p80\nfcwd\nnrelative/dir\n\
                   pbad\nfcwd\nn/nowhere\n\
                   p81\nfcwd\n";
        assert_eq!(
            parse_lsof_cwd(out),
            HashMap::from([
                (67560, PathBuf::from("/private/tmp")),
                (73590, PathBuf::from("/Users/me/Projects/my app")),
            ])
        );
        assert_eq!(parse_lsof_cwd(""), HashMap::new());
    }

    /// A fresh folder for a test, resolved; removed by the test.
    #[cfg(unix)]
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gss-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dunce::canonicalize(dir).unwrap()
    }

    #[cfg(unix)]
    #[test]
    fn a_session_folder_s_project_is_its_nearest_repository_else_itself() {
        let dir = scratch("roots");
        let (repo, inner) = (dir.join("repo"), dir.join("repo/vendor/inner"));
        let worktree = dir.join("worktree");
        let plain = dir.join("plain/app");
        for folder in [
            repo.join(".git"),
            repo.join("app/src"),
            inner.join(".git"),
            inner.join("lib"),
            worktree.join("web"),
            plain.clone(),
        ] {
            std::fs::create_dir_all(folder).unwrap();
        }
        // A worktree's `.git` is a file.
        std::fs::write(worktree.join(".git"), "gitdir: /elsewhere\n").unwrap();
        std::os::unix::fs::symlink(repo.join("app"), dir.join("link")).unwrap();
        std::fs::write(dir.join("file"), "").unwrap();

        let roots = [
            project_root(&repo.join("app/src")),
            project_root(&repo),
            project_root(&inner.join("lib")),
            project_root(&worktree.join("web")),
            project_root(&plain),
            project_root(&dir.join("link")),
            project_root(&dir.join("gone")),
            project_root(&dir.join("file")),
            project_root(Path::new("relative/app")),
        ];
        let listed = project_roots(vec![
            repo.join("app/src"),
            dir.join("link"),
            inner.join("lib"),
            dir.join("gone"),
        ]);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(
            roots,
            [
                Some(repo.clone()),
                Some(repo.clone()),
                // Nested: the inner repository's own.
                Some(inner.clone()),
                Some(worktree),
                // No repository: the folder.
                Some(plain),
                // A link: where it leads.
                Some(repo.clone()),
                None,
                None,
                None,
            ]
        );
        assert_eq!(listed, [repo, inner]);
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_is_in_a_project_by_whole_components_once_resolved() {
        let dir = scratch("inside");
        let (app, inner) = (dir.join("a/app"), dir.join("a/app/vendor/inner"));
        for folder in [app.join("web"), dir.join("a/application"), inner.join("x")] {
            std::fs::create_dir_all(folder).unwrap();
        }
        std::os::unix::fs::symlink(app.join("web"), dir.join("link")).unwrap();
        let roots = [app.clone()];
        let answers = [
            inside(&app, &roots),
            inside(&app.join("web"), &roots),
            inside(&dir.join("a/app/web/../web"), &roots),
            inside(&inner.join("x"), &roots),
            inside(&dir.join("link"), &roots),
            inside(&dir.join("a/application"), &roots),
            inside(&dir.join("a"), &roots),
            inside(&app.join("gone"), &roots),
            inside(&app, &[]),
            // Nested repositories: the inner one's project holds only it.
            inside(&app.join("web"), std::slice::from_ref(&inner)),
            inside(&inner.join("x"), std::slice::from_ref(&inner)),
        ];
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(
            answers,
            [
                true, true, true, true, true, false, false, false, false, false, true
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn only_listeners_whose_process_works_in_a_project_are_kept() {
        let dir = scratch("kept");
        let (project, other) = (dir.join("project"), dir.join("other"));
        for folder in [project.join("web"), other.clone()] {
            std::fs::create_dir_all(folder).unwrap();
        }
        let cwds = HashMap::from([
            (10, project.join("web")),
            (11, project.clone()),
            (12, other),
            (13, project.join("gone")),
        ]);
        let kept = in_projects(
            vec![
                listener("127.0.0.1", 3000, Some(10), Some("node")),
                listener("127.0.0.1", 3001, Some(11), None),
                listener("127.0.0.1", 3002, Some(12), Some("docker")),
                listener("127.0.0.1", 3003, Some(13), None),
                listener("127.0.0.1", 3004, Some(14), None),
                listener("127.0.0.1", 3005, None, None),
            ],
            std::slice::from_ref(&project),
            &cwds,
        );
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(
            kept,
            [
                listener("127.0.0.1", 3000, Some(10), Some("node")),
                listener("127.0.0.1", 3001, Some(11), None),
            ]
        );
    }

    /// A command line as `ps` prints it: its words.
    fn words(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_string).collect()
    }

    #[test]
    fn ps_says_each_process_s_command_line() {
        // As `ps -ww -o pid=,command= -p 46013,46100,…` printed it on macOS.
        let out = "46013 next-server (v16.3.6)\n\
                   \x20 46100 node /Users/me/urbanmate/node_modules/.bin/vite\n\
                   46101 node /Users/me/urbanmate/node_modules/next/dist/bin/next dev\n\
                   \x20  801 python3 -m http.server 8000\n\
                   \x20 9999 /Library/Java/JavaVirtualMachines/temurin-21.jre/Contents/Home/bin/java \
                   -classpath /Users/me/.maestro/lib/maestro-cli.jar:/Users/me/.maestro/lib/kotlin.jar \
                   maestro.cli.AppKt studio\n\
                   bad line\n\
                   \x20 77\n\
                   \n";
        let lines = parse_ps(out);
        assert_eq!(lines.len(), 5, "{lines:?}");
        assert_eq!(lines[&46013], words("next-server (v16.3.6)"));
        assert_eq!(
            lines[&46100],
            words("node /Users/me/urbanmate/node_modules/.bin/vite")
        );
        assert_eq!(lines[&801], words("python3 -m http.server 8000"));
        assert_eq!(lines[&9999].len(), 5);
        assert_eq!(parse_ps(""), HashMap::new());
    }

    /// `ps` joins the arguments with spaces: a path with some in it is taken
    /// whole when it names a file, else cut at the first, as it came.
    #[cfg(unix)]
    #[test]
    fn a_path_with_spaces_is_whole_in_a_command_line_when_it_is_a_file() {
        let dir = scratch("spaces");
        let bin = dir.join("My App 2/node_modules/.bin");
        std::fs::create_dir_all(&bin).unwrap();
        for file in [bin.join("vite"), bin.join("engram"), dir.join("api")] {
            std::fs::write(file, "").unwrap();
        }
        let (bin, dir) = (bin.to_str().unwrap(), dir.to_str().unwrap());
        let out = format!(
            "1 node {bin}/vite --port 5173\n\
             2 {bin}/engram serve 7437\n\
             3 node -r {bin}/vite {dir}/api start\n\
             4 node {dir}/My App 2/gone.js dev\n\
             5 node {dir}/My App 2 {bin}/vite\n\
             6 node /{} {bin}/vite\n",
            "x ".repeat(5_000)
        );
        let lines = parse_ps(&out);
        let short = |pid: u32| short_command(&lines[&pid], None);
        let commands = [1, 2, 3, 4, 5, 6].map(short);
        let engram = is_engram(None, &lines[&2]);
        let (first, fifth) = (lines[&1].clone(), lines[&5].clone());
        std::fs::remove_dir_all(dir).unwrap();
        assert_eq!(
            commands,
            [
                Some("vite".into()),
                Some("engram".into()),
                Some("api start".into()),
                // No file: cut at its space, as `ps` leaves it.
                Some("My App".into()),
                Some("My App".into()),
                Some("x x".into()),
            ]
        );
        assert!(engram);
        assert_eq!(
            first,
            ["node", &format!("{bin}/vite"), "--port", "5173"].map(String::from)
        );
        // A folder is no file, and the path after it is another.
        assert_eq!(
            fifth,
            [
                "node",
                &format!("{dir}/My"),
                "App",
                "2",
                &format!("{bin}/vite")
            ]
            .map(String::from)
        );
    }

    #[test]
    fn proc_cmdline_says_a_process_s_arguments() {
        assert_eq!(
            parse_cmdline(b"node\0/srv/app/node_modules/.bin/vite\0--port\x005173\0"),
            words("node /srv/app/node_modules/.bin/vite --port 5173")
        );
        // A process that renamed itself: its title, padded with NULs.
        assert_eq!(
            parse_cmdline(b"next-server (v16.3.6)\0\0\0\0"),
            vec!["next-server (v16.3.6)".to_string()]
        );
        assert_eq!(parse_cmdline(b""), Vec::<String>::new());
    }

    #[test]
    fn a_server_s_command_is_its_title_its_script_or_its_program() {
        let short = |line: &str, process: Option<&str>| short_command(&words(line), process);
        // Renamed: its title (`ps` keeps the words; Linux, one argument).
        assert_eq!(
            short("next-server (v16.3.6)", Some("node")),
            Some("next-server (v16.3.6)".into())
        );
        assert_eq!(
            short_command(
                &["next-server (v16.3.6)".to_string()],
                Some("next-server (v1")
            ),
            Some("next-server (v16.3.6)".into())
        );
        // An interpreter's: its script's name and the argument after it.
        assert_eq!(
            short("node /x/node_modules/.bin/vite", Some("node")),
            Some("vite".into())
        );
        assert_eq!(
            short("node /x/node_modules/next/dist/bin/next dev", Some("node")),
            Some("next dev".into())
        );
        assert_eq!(
            short("python3 -m http.server 8000", Some("Python")),
            Some("http.server 8000".into())
        );
        assert_eq!(
            short("/usr/bin/python3.12 manage.py runserver", None),
            Some("manage.py runserver".into())
        );
        assert_eq!(
            short("node --inspect server.js --port 3000", None),
            Some("server.js".into())
        );
        assert_eq!(short("bun run dev", Some("bun")), Some("dev".into()));
        assert_eq!(
            short("deno run -A main.ts", Some("deno")),
            Some("main.ts".into())
        );
        assert_eq!(short("node", Some("node")), Some("node".into()));
        // Options whose value comes apart: past their value.
        assert_eq!(
            short("node -r dotenv/config app.ts", Some("node")),
            Some("app.ts".into())
        );
        assert_eq!(
            short(
                "node --import tsx --conditions development server.ts --port 3000",
                None
            ),
            Some("server.ts".into())
        );
        assert_eq!(
            short("node --require=ts-node/register app.ts", None),
            Some("app.ts".into())
        );
        assert_eq!(
            short("deno run --config deno.json main.ts", Some("deno")),
            Some("main.ts".into())
        );
        assert_eq!(
            short("deno run -c deno.json --allow-net main.ts", Some("deno")),
            Some("main.ts".into())
        );
        assert_eq!(
            short("bun --cwd web run dev", Some("bun")),
            Some("dev".into())
        );
        assert_eq!(
            short("bun -r ./preload.ts server.ts", Some("bun")),
            Some("server.ts".into())
        );
        assert_eq!(
            short("python3 -W ignore manage.py runserver", None),
            Some("manage.py runserver".into())
        );
        assert_eq!(
            short("python3 -X dev -m uvicorn app:main", None),
            Some("uvicorn app:main".into())
        );
        // Code given inline: no script, the program.
        assert_eq!(
            short("node -e require('http').createServer().listen(3000)", None),
            Some("node".into())
        );
        assert_eq!(
            short("python3 -c import http.server", None),
            Some("python3".into())
        );
        // Anything else: its program's name.
        assert_eq!(
            short(
                "/Library/Java/JavaVirtualMachines/temurin-21.jre/Contents/Home/bin/java -cp a.jar Main",
                Some("java")
            ),
            Some("java".into())
        );
        assert_eq!(
            short("java -cp a.jar Main", Some("java")),
            Some("java".into())
        );
        assert_eq!(
            short("/opt/homebrew/bin/hugo server -D", Some("hugo")),
            Some("hugo".into())
        );
        assert_eq!(
            short("/usr/local/bin/ruby bin/rails server", Some("ruby")),
            Some("ruby".into())
        );
        assert_eq!(
            short("puma 6.4.2 (tcp://127.0.0.1:3000) [app]", Some("ruby")),
            Some("puma 6.4.2 (tcp://127.0.0.1:3000) [app]".into())
        );
        assert_eq!(short("", Some("node")), None);
    }

    #[test]
    fn maestro_is_told_by_its_command_line_or_its_page_title() {
        assert!(is_maestro(&words(
            "/Library/Java/JavaVirtualMachines/temurin-21.jre/Contents/Home/bin/java \
             -classpath /Users/me/.maestro/lib/maestro-cli.jar maestro.cli.AppKt studio"
        )));
        assert!(is_maestro(&words("/opt/MAESTRO/bin/viewer --port 9999")));
        assert!(!is_maestro(&words("node /x/node_modules/.bin/vite")));
        assert!(!is_maestro(&[]));
        assert!(is_maestro_title(Some("Maestro Viewer")));
        assert!(is_maestro_title(Some(" maestro viewer ")));
        assert!(!is_maestro_title(Some("Vite App")));
        assert!(!is_maestro_title(None));
    }

    #[test]
    fn engram_is_told_by_its_own_program_not_by_a_mention() {
        let serve = words("/opt/homebrew/bin/engram serve 7437");
        assert!(is_engram(Some("engram"), &serve));
        // Either one alone says it.
        assert!(is_engram(None, &serve));
        assert!(is_engram(Some("engram"), &[]));
        assert!(is_engram(Some("engram.exe"), &[]));
        assert!(is_engram(None, &words(r"C:\Tools\Engram.EXE serve")));
        // Its path has a space, where `ps` cuts it.
        assert!(is_engram(
            Some("engram"),
            &words("/Users/My Name/go/bin/engram serve")
        ));
        // A project, a folder or an argument named engram isn't it.
        let vite = words("node /Users/me/engram/web/vite");
        assert!(!is_engram(Some("node"), &vite));
        assert!(!is_engram(None, &vite));
        assert!(!is_engram(None, &words("node engram")));
        assert!(!is_engram(None, &words("/Users/me/engram/bin/api serve")));
        assert!(!is_engram(
            Some("api"),
            &words("/Users/me/engram web/bin/api")
        ));
        assert!(!is_engram(Some("engram-web"), &words("./engram-web")));
        assert!(!is_engram(None, &[]));
    }

    #[cfg(unix)]
    #[test]
    fn a_server_is_named_by_its_package_else_by_its_folder_in_its_project() {
        let dir = scratch("names");
        let (urbanmate, plain) = (dir.join("urbanmate"), dir.join("plain"));
        for folder in [
            urbanmate.join(".git"),
            urbanmate.join("apps/web/src"),
            urbanmate.join("apps/api"),
            urbanmate.join("packages/ui"),
            urbanmate.join("packages/bad"),
            plain.join(".git"),
            plain.join("server/src"),
        ] {
            std::fs::create_dir_all(folder).unwrap();
        }
        let write = |path: PathBuf, text: &str| std::fs::write(path, text).unwrap();
        write(urbanmate.join("package.json"), r#"{"name":"urbanmate"}"#);
        write(
            urbanmate.join("apps/web/package.json"),
            r#"{"name":"  @urbanmate/web ","private":true}"#,
        );
        write(
            urbanmate.join("packages/ui/package.json"),
            r#"{"private":true}"#,
        );
        write(urbanmate.join("packages/bad/package.json"), "not json");
        // Above the project: not its.
        write(dir.join("package.json"), r#"{"name":"outer"}"#);
        let named = |folder: &Path, root: &Path| server_name(folder, root);
        let answers = [
            named(&urbanmate.join("apps/web/src"), &urbanmate),
            named(&urbanmate.join("apps/web"), &urbanmate),
            named(&urbanmate.join("apps/api"), &urbanmate),
            named(&urbanmate, &urbanmate),
            named(&urbanmate.join("packages/ui"), &urbanmate),
            named(&urbanmate.join("packages/bad"), &urbanmate),
            named(&plain.join("server/src"), &plain),
            named(&plain, &plain),
        ];
        let project = project_of(
            &urbanmate.join("apps/web/../web/src"),
            &[urbanmate.clone(), urbanmate.join("apps/web"), plain.clone()],
        );
        let nowhere = project_of(&dir, std::slice::from_ref(&urbanmate));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(
            answers,
            [
                Some("@urbanmate/web".to_string()),
                Some("@urbanmate/web".to_string()),
                // Its nearest package is the project's.
                Some("urbanmate".to_string()),
                Some("urbanmate".to_string()),
                // A package without a name, or unreadable: the folder.
                Some("urbanmate/packages/ui".to_string()),
                Some("urbanmate/packages/bad".to_string()),
                Some("plain/server/src".to_string()),
                Some("plain".to_string()),
            ]
        );
        // Its folder resolved, and the nearest project holding it.
        assert_eq!(
            project,
            Some((urbanmate.join("apps/web/src"), urbanmate.join("apps/web")))
        );
        assert_eq!(nowhere, None);
    }

    #[test]
    fn an_http_answer_is_a_server_titled_by_its_html_page() {
        let titled = |answer: &str| titled(answer.as_bytes());
        assert_eq!(
            titled(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\n\r\n\
                 <html><head><TITLE lang=en>\n  Vite &amp; React  \n</TITLE></head>"
            ),
            Some(Some("Vite & React".into()))
        );
        // No type, but a page.
        assert_eq!(
            titled("HTTP/1.0 200 OK\r\n\r\n<!DOCTYPE html><title>Docs</title>"),
            Some(Some("Docs".into()))
        );
        for untitled in [
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\r\n<html><body>no title</body>",
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\r\n<title>   </title>",
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\r\n<title>cut short",
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\r\n<titles>x</titles>",
            "HTTP/1.1 404 Not Found\r\nContent-Type: application/json\r\n\r\n{\"<title>\":1}",
            "HTTP/1.1 302 Found\r\nLocation: /login\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n",
        ] {
            assert_eq!(titled(untitled), Some(None), "{untitled}");
        }
        for not_http in [
            "",
            "SSH-2.0-OpenSSH_9.0\r\n",
            "HTTP",
            "http/1.1 200 OK\r\n\r\n",
        ] {
            assert_eq!(titled(not_http), None, "{not_http:?}");
        }
        // Within the first 64 KiB only, and at most 200 characters.
        let late = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\r\n{}<title>Late</title>",
            " ".repeat(TITLE_WITHIN)
        );
        assert_eq!(titled(&late), Some(None));
        let long = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\r\n<title>{}</title>",
            "é".repeat(300)
        );
        assert_eq!(titled(&long), Some(Some("é".repeat(TITLE_CHARS))));
    }

    /// The page's own title, read once it ended and no sooner: what isn't an
    /// element of the page (a comment, an attribute, a script's text) is
    /// neither its title nor its end.
    #[test]
    fn a_page_is_titled_by_its_first_title_element() {
        let head = "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\r\n";
        for before in [
            "<!-- <title>Old</title> -->",
            "<!-- > <title>Old</title> -- > <!-- -->",
            "<!--><!--->",
            "<script>let page = '<title>Old</title>'</script>",
            "<SCRIPT type=module>'</scripts><title>Old</title>'</Script >",
            "<style>/* <title>Old</title> */</style>",
            "<noscript><title>Old</title></noscript>",
            "<textarea><!-- <title>Old</title></textarea>",
            "<meta content=\"<title>Old</title>\"><meta content = '>\"<title>Old</title>'>",
            "<p title=it's>1 < 2 <3</p>",
            "<title-bar>Old</title-bar><titles>Old</titles>",
            "<!doctype html PUBLIC \"-//W3C\"><?xml?></p>",
        ] {
            let open = format!("{head}{before}<title lang=en>Shop");
            let page = format!("{open}</title>");
            let said = titled(page.as_bytes());
            assert_eq!(said, Some(Some("Shop".into())), "{before}");
            for end in 0..=open.len() {
                assert!(!answered(&page.as_bytes()[..end]), "{}", &page[..end]);
            }
            assert!(answered(page.as_bytes()), "{page}");
        }
        // One left open holds all that follows.
        for before in ["<!-- ", "<script>", "<a title=\"", "<title>"] {
            let page = format!("{head}{before}<title>Shop<b>");
            assert_eq!(titled(page.as_bytes()), Some(None), "{before}");
            assert!(!answered(page.as_bytes()), "{before}");
        }
    }

    /// However a page is made, it is read about once: one that made the
    /// search start over at each tag would take hours here.
    #[test]
    fn a_page_s_title_is_looked_for_in_one_pass() {
        let began = Instant::now();
        for piece in [
            "<",
            "<!--",
            "<!-->",
            "<a ",
            "<a>",
            "<a b=\"",
            "<script>",
            "</script",
            "<title",
            "<title>",
            "</title",
            "<!--<script><title>",
        ] {
            for before in ["", "<script>", "<title>"] {
                let page = format!("{before}{}", piece.repeat(1024 * 1024 / piece.len()));
                let _ = std::hint::black_box(title(page.as_bytes()));
            }
        }
        assert!(began.elapsed() < Duration::from_secs(300));
    }

    /// An answer that says no type is a page or not by how its body starts:
    /// waited for while it could still be one.
    #[test]
    fn an_untyped_answer_is_read_until_its_body_says_what_it_is() {
        let head = "HTTP/1.0 200 OK\r\n\r\n";
        for page in [
            " \n<!DOCTYPE html><title>Docs</title>",
            "<HTML><title>Docs</title>",
        ] {
            let page = format!("{head}{page}");
            for end in 0..page.len() - ">".len() {
                assert!(!answered(&page.as_bytes()[..end]), "{}", &page[..end]);
            }
            assert!(answered(page.as_bytes()), "{page}");
            assert_eq!(titled(page.as_bytes()), Some(Some("Docs".into())), "{page}");
        }
        for other in ["{\"a\":1}", "<htm>", "<!doctype svg", "  hello"] {
            assert!(answered(format!("{head}{other}").as_bytes()), "{other}");
        }
        // It has no body to wait for.
        assert!(answered(b"HTTP/1.1 304 Not Modified\r\n\r\n"));
    }

    #[test]
    fn a_probe_reads_until_it_knows_enough() {
        let enough = |answer: &str| answered(answer.as_bytes());
        assert!(!enough(""));
        assert!(!enough("HTT"));
        assert!(enough("SSH-2.0"));
        assert!(!enough("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n"));
        assert!(enough("HTTP/1.1 204 No Content\r\n\r\n"));
        assert!(!enough(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\r\n<title>Vite"
        ));
        assert!(enough(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\r\n<title>Vite</TITLE>"
        ));
    }

    #[test]
    fn a_port_speaks_http_when_its_answer_starts_so() {
        // As Node, Python's http.server, Go and WEBrick refused
        // `classifying` (checked against each, by hand).
        for http in [
            &b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n"[..],
            b"HTTP/1.0 400 Bad request syntax ('GET / x HTTP/1.1')\r\n",
            b"HTTP/1.1 200 OK\r\n",
            b"HTTP/",
        ] {
            assert_eq!(speaks_http(http), Some(true), "{http:?}");
        }
        for not_http in [
            &b"SSH-2.0-OpenSSH_9.0\r\n"[..],
            b"http/1.1 400",
            b"<html>",
            b"HTTX",
            b"\x15\x03\x01",
        ] {
            assert_eq!(speaks_http(not_http), Some(false), "{not_http:?}");
        }
        for unsure in [&b""[..], b"H", b"HTTP"] {
            assert_eq!(speaks_http(unsure), None, "{unsure:?}");
        }
    }

    #[test]
    fn a_port_is_told_with_a_request_line_its_http_layer_refuses() {
        assert_eq!(
            classifying(5173),
            "GET / x HTTP/1.1\r\nHost: localhost:5173\r\nUser-Agent: gentle-shell-server\r\n\
             Content-Length: x\r\n\r\n"
        );
    }

    #[test]
    fn a_title_is_kept_only_from_a_whole_http_answer_that_is_no_server_error() {
        let page = b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\r\n<title>Next</title>";
        assert_eq!(title_of(page, true), Fetched::Lasting("Next".into()));
        let json = b"HTTP/1.1 404 Not Found\r\nContent-Type: application/json\r\n\r\n{}";
        assert_eq!(title_of(json, true), Fetched::ForNow(None));
        // Cut short by its deadline, not HTTP, or a server's error: unread.
        assert_eq!(title_of(page, false), Fetched::ForNow(None));
        assert_eq!(title_of(b"SSH-2.0\r\n", true), Fetched::ForNow(None));
        assert_eq!(title_of(b"", true), Fetched::ForNow(None));
        let error = b"HTTP/1.1 500 Internal Server Error\r\nContent-Type: text/html\r\n\r\n<title>Oops</title>";
        assert_eq!(title_of(error, true), Fetched::ForNow(None));
    }

    /// Titles asked by [`slow_title`] now, and the most at once.
    static ASKING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    static MOST: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    /// A page's title as asked: `T<port>` after a while; port 9's unread.
    fn slow_title(listener: &Listener) -> Fetched {
        use std::sync::atomic::Ordering::SeqCst;
        let now = ASKING.fetch_add(1, SeqCst) + 1;
        MOST.fetch_max(now, SeqCst);
        std::thread::sleep(Duration::from_millis(100));
        ASKING.fetch_sub(1, SeqCst);
        match listener.port {
            9 => Fetched::ForNow(None),
            port => Fetched::Lasting(format!("T{port}")),
        }
    }

    /// Wait up to 20 s for no title of `titles` to be asked.
    fn settled(titles: &Mutex<Titles>) {
        let until = Instant::now() + Duration::from_secs(20);
        loop {
            {
                let kept = titles.lock().unwrap();
                if kept.asking == 0 && kept.queued.is_empty() {
                    return;
                }
            }
            assert!(Instant::now() < until, "titles never settled");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn titles_are_asked_four_at_once_kept_and_asked_again_a_minute_after_failing() {
        let titles = Arc::new(Mutex::new(Titles::default()));
        let server = |pid: u32, port: u16| listener("127.0.0.1", port, Some(pid), None);
        let servers: Vec<Listener> = (1..=10).map(|port| server(100, port)).collect();
        want_titles(&titles, &servers, slow_title);
        // Nothing waits for them.
        assert_eq!(titles.lock().unwrap().title(&(Some(100), 1)), None);
        settled(&titles);
        let most = MOST.load(std::sync::atomic::Ordering::SeqCst);
        assert!((1..=TITLES_AT_ONCE).contains(&most), "{most} at once");
        {
            let kept = titles.lock().unwrap();
            assert_eq!(kept.title(&(Some(100), 3)), Some("T3".into()));
            assert_eq!(kept.title(&(Some(100), 9)), None);
            assert!(matches!(
                kept.by_server.get(&(Some(100), 9)),
                Some(Title::ForNow(None, _))
            ));
        }
        // Known, or unread within the minute: not asked again.
        want_titles(&titles, &servers, slow_title);
        assert!(titles.lock().unwrap().waiting.is_empty());
        // A minute after: asked again.
        let long_ago = Instant::now().checked_sub(TITLE_RETRY + Duration::from_secs(1));
        if let Some(long_ago) = long_ago {
            titles
                .lock()
                .unwrap()
                .by_server
                .insert((Some(100), 9), Title::ForNow(None, long_ago));
            want_titles(&titles, &servers, slow_title);
            assert!(titles.lock().unwrap().queued.contains_key(&(Some(100), 9)));
            settled(&titles);
        }
        // Its process gone from its port (another listens there): forgotten,
        // and the new one's asked.
        titles
            .lock()
            .unwrap()
            .keep(&HashSet::from([(Some(100), 3), (Some(200), 4)]));
        assert_eq!(titles.lock().unwrap().title(&(Some(100), 4)), None);
        want_titles(&titles, &[server(100, 3), server(200, 4)], slow_title);
        settled(&titles);
        let kept = titles.lock().unwrap();
        assert_eq!(kept.by_server.len(), 2);
        assert_eq!(kept.title(&(Some(100), 3)), Some("T3".into()));
        assert_eq!(kept.title(&(Some(200), 4)), Some("T4".into()));
    }

    /// Whether the first title asked of port 5173 may be answered; how many
    /// were asked.
    static OLD_ANSWERS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    static REOPENED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    /// `Old`, once [`OLD_ANSWERS`], when asked first; then `New`, at once.
    fn reopened_title(_: &Listener) -> Fetched {
        use std::sync::atomic::Ordering::SeqCst;
        if REOPENED.fetch_add(1, SeqCst) > 0 {
            return Fetched::Lasting("New".into());
        }
        while !OLD_ANSWERS.load(SeqCst) {
            std::thread::sleep(Duration::from_millis(5));
        }
        Fetched::Lasting("Old".into())
    }

    /// A process that closes its port and opens it again while its title is
    /// being asked is another server: what the first answers, late, is no
    /// title of the second's, before or after its own comes.
    #[test]
    fn a_title_asked_before_a_port_was_reopened_is_dropped() {
        use std::sync::atomic::Ordering::SeqCst;
        let titles = Arc::new(Mutex::new(Titles::default()));
        let server = [listener("127.0.0.1", 5173, Some(100), None)];
        let key = key_of(&server[0]);
        let wait = |what: &str, done: &dyn Fn() -> bool| {
            let until = Instant::now() + Duration::from_secs(20);
            while !done() {
                assert!(Instant::now() < until, "{what} never happened");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        want_titles(&titles, &server, reopened_title);
        wait("the first being asked", &|| REOPENED.load(SeqCst) == 1);
        // Closed, then open again, listed both times.
        titles.lock().unwrap().keep(&HashSet::new());
        want_titles(&titles, &server, reopened_title);
        wait("the second's title", &|| {
            titles.lock().unwrap().title(&key).is_some()
        });
        assert_eq!(titles.lock().unwrap().title(&key), Some("New".into()));
        OLD_ANSWERS.store(true, SeqCst);
        settled(&titles);
        assert_eq!(titles.lock().unwrap().title(&key), Some("New".into()));
    }

    #[test]
    fn the_hub_record_names_its_port() {
        assert_eq!(recorded_port(r#"{"port":51576,"pid":4242}"#), Some(51576));
        assert_eq!(recorded_port(r#"{"port":51576}"#), Some(51576));
        for bad in [
            r#"{"pid":4242}"#,
            r#"{"port":0,"pid":1}"#,
            r#"{"port":70000,"pid":1}"#,
            r#"{"port":"51576"}"#,
            "not json",
            "",
        ] {
            assert_eq!(recorded_port(bad), None, "{bad}");
        }
    }

    /// Without a record there is no hub; one that is there but can't be read
    /// or names no port isn't that: which port is the hub's isn't known.
    #[test]
    fn a_hub_record_that_cannot_be_read_is_not_none() {
        let dir = std::env::temp_dir().join(format!("gss-hubrec-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(hub_port_in(&dir), Ok(None));
        let record = dir.join("devices").join("hub.json");
        std::fs::create_dir_all(record.parent().unwrap()).unwrap();
        assert_eq!(hub_port_in(&dir), Ok(None));
        std::fs::write(&record, r#"{"port":51576,"pid":1}"#).unwrap();
        assert_eq!(hub_port_in(&dir), Ok(Some(51576)));
        std::fs::write(&record, r#"{"port":51"#).unwrap();
        assert_eq!(
            hub_port_in(&dir),
            Err("the device hub's record can't be read: it names no port".into())
        );
        // A folder in its place can't be read on any system.
        std::fs::remove_file(&record).unwrap();
        std::fs::create_dir(&record).unwrap();
        let why = hub_port_in(&dir).unwrap_err();
        assert!(
            why.starts_with("the device hub's record can't be read: "),
            "{why}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_hub_lists_its_running_devices_that_can_be_pinned() {
        let list = br#"{"simulators":[
            {"id":"A-1","name":" iPad ","booted":true},
            {"id":"A-2","name":"Off","booted":false},
            {"id":"A-3","name":"Phone","booted":true,"physical":true},
            {"id":"a b","name":"Odd","booted":true},
            {"name":"No id","booted":true}],
          "emulators":[{"id":"emulator-5554","booted":true}]}"#;
        assert_eq!(
            booted_devices(list),
            Ok(Running {
                booted: vec![
                    json!({"id": "A-1", "name": "iPad", "platform": "ios"}),
                    json!({"id": "emulator-5554", "name": "emulator-5554", "platform": "android"}),
                ],
                error: None,
            })
        );
        assert_eq!(booted_devices(b"{}"), Ok(Running::default()));
        for bad in [&b""[..], b"[]", b"<html>"] {
            assert_eq!(
                booted_devices(bad),
                Err("the device hub's list is unreadable".into())
            );
        }
    }

    #[test]
    fn an_answer_status_is_read_from_its_first_line() {
        assert_eq!(status_of(b"HTTP/1.1 200 OK\r\n"), Some(200));
        assert_eq!(status_of(b"HTTP/1.0 204 No Content\r\n\r\n"), Some(204));
        assert_eq!(status_of(b"HTTP/1.1 503 Busy\r\n"), Some(503));
        assert_eq!(status_of(b"SSH-2.0\r\n"), None);
        assert_eq!(status_of(b"HTTP/1.1 2"), None);
        assert_eq!(status_of(b""), None);
    }

    #[test]
    fn the_app_folder_is_where_the_desktop_app_keeps_it() {
        let home = || Some(PathBuf::from("/home/me"));
        let name = "gentle-shell-gpui";
        assert_eq!(
            data_dir(Some("/tmp/app".into()), System::MacOs, home()),
            Some("/tmp/app".into())
        );
        assert_eq!(
            data_dir(None, System::MacOs, home()),
            Some(PathBuf::from("/home/me/Library/Application Support").join(name))
        );
        assert_eq!(
            data_dir(None, System::Unix(None), home()),
            Some(PathBuf::from("/home/me/.local/share").join(name))
        );
        assert_eq!(
            data_dir(None, System::Unix(Some("/xdg".into())), home()),
            Some(PathBuf::from("/xdg").join(name))
        );
        assert_eq!(
            data_dir(None, System::Unix(Some("rel".into())), home()),
            Some(PathBuf::from("/home/me/.local/share").join(name))
        );
        assert_eq!(
            data_dir(None, System::Windows(Some("/roaming".into())), home()),
            Some(PathBuf::from("/roaming").join(name))
        );
        assert_eq!(
            data_dir(None, System::Windows(None), home()),
            Some(PathBuf::from("/home/me/AppData/Roaming").join(name))
        );
        assert_eq!(data_dir(None, System::MacOs, None), None);
    }

    /// The status JSONs the desktop's previews check is pinned on too
    /// (`settings/remote.rs`,
    /// `the_desktop_check_reads_the_gateway_route_as_the_server_does`), with
    /// the URL both say: the two read the route by one rule
    /// (`pi_rpc::remote::phone_serve::gateway_route`).
    fn shared_route_cases() -> Vec<(Value, Option<&'static str>)> {
        let both = json!({
            "TCP": {"443": {"HTTPS": true}, "8444": {"HTTPS": true}},
            "Web": {
                "studio.example.ts.net:443":
                    {"Handlers": {"/": {"Proxy": "http://127.0.0.1:47472/prefix"}}},
                "studio.example.ts.net:8444":
                    {"Handlers": {"/": {"Proxy": "http://127.0.0.1:47473"}}}
            }
        });
        let mut funnel = both.clone();
        funnel["AllowFunnel"] = json!({"studio.example.ts.net:8444": true});
        let mut extra = both.clone();
        extra["Web"]["studio.example.ts.net:8444"]["Handlers"]["/x"] =
            json!({"Proxy": "http://127.0.0.1:1"});
        let mut plain = both.clone();
        plain["TCP"]["8444"] = json!({"HTTP": true});
        let foreground = json!({"Foreground": {"abc": both.clone()}});
        let renamed = json!({"TCP": {"8444": {"HTTPS": true}}, "Web": {"old.example.ts.net:8444":
            {"Handlers": {"/": {"Proxy": "http://127.0.0.1:47473"}}}}});
        let on_443 = json!({"TCP": {"443": {"HTTPS": true}}, "Web": {"studio.example.ts.net:443":
            {"Handlers": {"/": {"Proxy": "http://localhost:47473/"}}}}});
        vec![
            (both, Some("https://studio.example.ts.net:8444")),
            (on_443, None),
            (funnel, None),
            (extra, None),
            (plain, None),
            (foreground, None),
            (renamed, None),
        ]
    }

    #[test]
    fn the_server_reads_the_gateway_route_as_the_desktop_does() {
        // Published: on its port; else (on phone access's alone too) on the
        // usual one, or the next when something else is there; none where the
        // route isn't safe, but why.
        let command = |https: u16| {
            Some(format!(
                "tailscale serve --bg --https={https} http://127.0.0.1:47473"
            ))
        };
        let commands = [
            command(8444),
            command(8444),
            None,
            None,
            None,
            None,
            command(8445),
        ];
        for (index, (status, url)) in shared_route_cases().into_iter().enumerate() {
            let route = gateway_route(&status, 47473, "studio.example.ts.net");
            let part = GatewayPart::new(47473, &route);
            assert_eq!(part.url.as_deref(), url, "{status}");
            assert_eq!(part.command, commands[index], "{status}");
            assert_eq!(part.error.is_some(), part.command.is_none(), "{status}");
        }
    }

    #[test]
    fn the_gateway_part_names_its_url_and_the_command_that_publishes_it() {
        let published = |port| GatewayRoute::Published {
            host: "box.tail1234.ts.net".into(),
            port,
        };
        assert_eq!(
            gateway_json(47473, &GatewayRoute::Missing { https: 8445 }),
            json!({"port": 47473, "url": null, "error": null,
                "command": "tailscale serve --bg --https=8445 http://127.0.0.1:47473"})
        );
        assert_eq!(
            gateway_json(47473, &GatewayRoute::Unsafe),
            json!({"port": 47473, "url": null, "command": null, "error": UNSAFE_ROUTE})
        );
        assert_eq!(
            gateway_json(5000, &published(8445)),
            json!({"port": 5000, "url": "https://box.tail1234.ts.net:8445", "error": null,
                "command": "tailscale serve --bg --https=8445 http://127.0.0.1:5000"})
        );
    }

    #[test]
    fn the_gateway_part_is_typed_for_this_crate_s_callers() {
        let published = GatewayRoute::Published {
            host: "box.tail1234.ts.net".into(),
            port: 8444,
        };
        assert_eq!(
            GatewayPart::new(47473, &published),
            GatewayPart {
                port: 47473,
                url: Some("https://box.tail1234.ts.net:8444".into()),
                command: Some("tailscale serve --bg --https=8444 http://127.0.0.1:47473".into()),
                error: None,
            }
        );
        assert_eq!(
            GatewayPart::new(5000, &GatewayRoute::Missing { https: 8444 }),
            GatewayPart {
                port: 5000,
                url: None,
                command: Some("tailscale serve --bg --https=8444 http://127.0.0.1:5000".into()),
                error: None,
            }
        );
        assert_eq!(
            GatewayPart::new(5000, &published).to_json(),
            gateway_json(5000, &published)
        );
    }

    #[test]
    fn a_listener_is_asked_on_its_own_address() {
        let asked = |address: &str| addresses(&listener(address, 5173, None, None));
        let at = |address: &str| address.parse::<SocketAddr>().unwrap();
        assert_eq!(asked("127.0.0.1"), [at("127.0.0.1:5173")]);
        assert_eq!(asked("::ffff:127.0.0.1"), [at("127.0.0.1:5173")]);
        assert_eq!(asked("::1"), [at("[::1]:5173")]);
        assert_eq!(asked("127.0.0.2"), [at("127.0.0.2:5173")]);
        // On every address: as the gateway reaches it.
        for any in ["0.0.0.0", "::"] {
            assert_eq!(asked(any), [at("127.0.0.1:5173"), at("[::1]:5173")]);
        }
    }

    #[test]
    fn a_port_that_answers_nothing_to_the_odd_request_is_asked_plainly() {
        assert_eq!(
            plainly(5173),
            "GET / HTTP/1.0\r\nHost: localhost:5173\r\nUser-Agent: gentle-shell-server\r\n\r\n"
        );
    }

    /// Pages as asked, counted by port: port 1's titled for good, port 2's
    /// untitled, port 3's a 404's titled.
    static PAGES_ASKED: [std::sync::atomic::AtomicUsize; 4] =
        [const { std::sync::atomic::AtomicUsize::new(0) }; 4];

    fn page_title(listener: &Listener) -> Fetched {
        PAGES_ASKED[usize::from(listener.port)].fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        match listener.port {
            1 => Fetched::Lasting("App".into()),
            2 => Fetched::ForNow(None),
            _ => Fetched::ForNow(Some("Not Found".into())),
        }
    }

    #[test]
    fn a_title_read_only_for_now_is_asked_again_a_minute_later() {
        let asked = || {
            PAGES_ASKED
                .iter()
                .map(|count| count.load(std::sync::atomic::Ordering::SeqCst))
                .collect::<Vec<_>>()
        };
        let titles = Arc::new(Mutex::new(Titles::default()));
        let servers: Vec<Listener> = (1..=3)
            .map(|port| listener("127.0.0.1", port, Some(7), None))
            .collect();
        want_titles(&titles, &servers, page_title);
        settled(&titles);
        let shown = |titles: &Mutex<Titles>| {
            let kept = titles.lock().unwrap();
            (1..=3)
                .map(|port| kept.title(&(Some(7), port)))
                .collect::<Vec<_>>()
        };
        let expected = vec![Some("App".to_string()), None, Some("Not Found".to_string())];
        assert_eq!(shown(&titles), expected);
        // Within the minute: none asked again.
        want_titles(&titles, &servers, page_title);
        settled(&titles);
        assert_eq!(asked(), [0, 1, 1, 1]);
        // A minute later: those read only for now, shown meanwhile.
        let Some(long_ago) = Instant::now().checked_sub(TITLE_RETRY + Duration::from_secs(1))
        else {
            return;
        };
        for title in titles.lock().unwrap().by_server.values_mut() {
            if let Title::ForNow(_, at) = title {
                *at = long_ago;
            }
        }
        want_titles(&titles, &servers, page_title);
        assert_eq!(shown(&titles), expected);
        settled(&titles);
        assert_eq!(asked(), [0, 1, 2, 2]);
        assert_eq!(shown(&titles), expected);
    }

    #[test]
    fn a_title_is_for_good_only_from_a_whole_2xx_page() {
        let page = b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\r\n<title>Next</title>";
        assert_eq!(title_of(page, true), Fetched::Lasting("Next".into()));
        let untitled = b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\r\n<p>hi</p>";
        assert_eq!(title_of(untitled, true), Fetched::ForNow(None));
        let missing =
            b"HTTP/1.1 404 Not Found\r\nContent-Type: text/html\r\n\r\n<title>Nope</title>";
        assert_eq!(
            title_of(missing, true),
            Fetched::ForNow(Some("Nope".into()))
        );
        let moved = b"HTTP/1.1 302 Found\r\nLocation: /login\r\n\r\n";
        assert_eq!(title_of(moved, true), Fetched::ForNow(None));
    }

    /// The hub's devices as read, counted: after a while, port 1's one
    /// device; port 2's, why not; port 3, no hub.
    static DEVICE_READS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    fn slow_devices(port: u16) -> Option<Running> {
        DEVICE_READS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(500));
        (port != 3).then(|| Running {
            booted: (port == 1)
                .then(|| json!({"id": "A", "name": "A", "platform": "ios"}))
                .into_iter()
                .collect(),
            error: (port == 2).then(|| "down".into()),
        })
    }

    /// Wait up to 20 s for no read of `devices` to be under way.
    fn devices_settled(devices: &Mutex<Devices>) {
        let until = Instant::now() + Duration::from_secs(20);
        while devices.lock().unwrap().reading {
            assert!(Instant::now() < until, "the devices were never read");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn the_hub_s_devices_are_read_in_the_background_and_kept() {
        use std::sync::atomic::Ordering::SeqCst;
        let devices = Arc::new(Mutex::new(Devices::default()));
        // Not read yet: none, without waiting for them; asked again
        // meanwhile, read once.
        let none = json!({"port": 1, "booted": [], "read": false, "error": null});
        assert_eq!(hub_devices(&devices, 1, slow_devices), none);
        assert_eq!(hub_devices(&devices, 1, slow_devices), none);
        devices_settled(&devices);
        assert_eq!(DEVICE_READS.load(SeqCst), 1);
        assert_eq!(
            hub_devices(&devices, 1, slow_devices),
            json!({"port": 1, "booted": [{"id": "A", "name": "A", "platform": "ios"}],
                "read": true, "error": null})
        );
        // Another hub: what was read of the last isn't its.
        assert_eq!(
            hub_devices(&devices, 2, slow_devices),
            json!({"port": 2, "booted": [], "read": false, "error": null})
        );
        devices_settled(&devices);
        assert_eq!(
            hub_devices(&devices, 2, slow_devices),
            json!({"port": 2, "booted": [], "read": true, "error": "down"})
        );
        // No hub there: not read yet, then none.
        let read = |on: &Value| on["read"].clone();
        assert_eq!(read(&hub_devices(&devices, 3, slow_devices)), json!(false));
        devices_settled(&devices);
        assert_eq!(hub_devices(&devices, 3, slow_devices), Value::Null);
    }

    #[test]
    fn a_failed_listing_says_why_with_the_last_list_while_recent() {
        let last = Mutex::new(None);
        let now = Instant::now();
        let listed = Listed {
            servers: vec![listener("127.0.0.1", 3000, Some(1), None)],
            identities: HashMap::from([(1, Identity::default())]),
        };
        // Never listed: none, and why.
        assert_eq!(
            kept_list(&last, Err("no lsof".into()), now),
            (Listed::default(), json!("no lsof"))
        );
        assert_eq!(
            kept_list(&last, Ok(listed.clone()), now),
            (listed.clone(), Value::Null)
        );
        let soon = now + LISTED_FOR - Duration::from_millis(1);
        assert_eq!(
            kept_list(&last, Err("no lsof".into()), soon),
            (listed.clone(), json!("no lsof"))
        );
        // A failed read doesn't make the last list any newer.
        let late = now + LISTED_FOR;
        assert_eq!(
            kept_list(&last, Err("no lsof".into()), late),
            (Listed::default(), json!("no lsof"))
        );
    }
}
