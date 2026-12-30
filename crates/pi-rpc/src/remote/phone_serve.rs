//! Bounded, read-only query of the local Tailscale Serve configuration, and
//! the rule the server's `phone-url` and the desktop app's settings read the
//! preview gateway's routes by ([`gateway_routes`]), with the HTTPS ports to
//! publish them on.

use std::collections::{BTreeMap, HashSet};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

use super::proxy::WebProxy;

const ARGS: [&str; 3] = ["serve", "status", "--json"];
const NODE_ARGS: [&str; 3] = ["status", "--json", "--peers=false"];
const LIMIT: usize = 256 * 1024;
const TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeError<E> {
    Unavailable,
    Changed,
    Verification(E),
}

pub fn probe_diagnosed_with<T: PartialEq, E: PartialEq>(
    mut run: impl FnMut(&[&str]) -> Option<String>,
    mut verify: impl FnMut(&str, &str) -> Result<T, E>,
) -> Result<T, ProbeError<E>> {
    let before = run(&NODE_ARGS).ok_or(ProbeError::Unavailable)?;
    let status = run(&ARGS).ok_or(ProbeError::Unavailable)?;
    let after = run(&NODE_ARGS).ok_or(ProbeError::Unavailable)?;
    if [before.len(), status.len(), after.len()]
        .into_iter()
        .any(|len| len > LIMIT)
    {
        return Err(ProbeError::Unavailable);
    }
    let first = verify(&status, &before);
    let second = verify(&status, &after);
    if first != second {
        return Err(ProbeError::Changed);
    }
    first.map_err(ProbeError::Verification)
}

pub fn probe_diagnosed<T: PartialEq, E: PartialEq>(
    verify: impl FnMut(&str, &str) -> Result<T, E>,
) -> Result<T, ProbeError<E>> {
    let program = std::env::var_os("GENTLE_SHELL_TAILSCALE")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(|| crate::find_program("tailscale"))
        .or_else(|| {
            let app = PathBuf::from("/Applications/Tailscale.app/Contents/MacOS/Tailscale");
            app.is_file().then_some(app)
        })
        .ok_or(ProbeError::Unavailable)?;
    #[cfg(windows)]
    let program = if program
        .parent()
        .is_some_and(|dir| !dir.as_os_str().is_empty())
    {
        std::path::absolute(program).map_err(|_| ProbeError::Unavailable)?
    } else {
        program
    };
    probe_diagnosed_with(|args| ask(&program, args), verify)
}

/// What the Tailscale CLI `program` prints for `args`; none when it fails or
/// takes too long.
fn ask(program: &Path, args: &[&str]) -> Option<String> {
    let mut command = crate::command(program);
    // The macOS app's binary is GUI and CLI in one: without a terminal it is
    // the GUI unless `TAILSCALE_BE_CLI` is set.
    command.args(args).env("TAILSCALE_BE_CLI", "1");
    read_status(&mut command)
}

/// Probe and verify synchronously. Call from a background executor, not a UI thread.
pub fn probe(mut verify: impl FnMut(&str, &str) -> Option<String>) -> Option<String> {
    probe_diagnosed(|status, node| verify(status, node).ok_or(())).ok()
}

/// Execute the status query through a caller-supplied runner and verify the response.
pub fn probe_with(
    mut run: impl FnMut(&[&str]) -> Option<String>,
    mut verify: impl FnMut(&str, &str) -> Option<String>,
) -> Option<String> {
    let node_before = run(&NODE_ARGS)?;
    let status = run(&ARGS)?;
    let node_after = run(&NODE_ARGS)?;
    if [node_before.len(), status.len(), node_after.len()]
        .into_iter()
        .any(|len| len > LIMIT)
    {
        return None;
    }
    let before = verify(&status, &node_before)?;
    (verify(&status, &node_after).as_deref() == Some(before.as_str())).then_some(before)
}

/// How many listeners the preview gateway has, each with one page at a time.
pub const GATEWAY_LISTENERS: u16 = 4;

/// The loopback ports of the preview gateway on `gateway`: that one and the
/// next ones up, [`GATEWAY_LISTENERS`] in all.
pub fn gateway_ports(gateway: u16) -> impl Iterator<Item = u16> {
    gateway..=gateway.saturating_add(GATEWAY_LISTENERS - 1)
}

/// The HTTPS port suggested to publish the preview gateway on, beside phone
/// access's route, unless something else is served there
/// ([`gateway_https_port`]).
pub const GATEWAY_HTTPS_PORT: u16 = 8444;

/// The HTTPS port phone access is published on: its command names none
/// (`tailscale serve --bg http://…`), so it replaces what this one serves.
const PHONE_HTTPS_PORT: u16 = 443;

/// The HTTPS port to publish the preview gateway on while the `tailscale
/// serve` configuration `status` has no route to it: [`GATEWAY_HTTPS_PORT`],
/// or the next one up nothing uses there, on any name and in any way (a
/// `TCP`, `Web` or `AllowFunnel` entry, a foreground one's too), since
/// `tailscale serve --https=<port>` replaces the route a port has. With
/// every one taken, [`GATEWAY_HTTPS_PORT`].
pub fn gateway_https_port(status: &Value) -> u16 {
    free_https_ports(status)
        .next()
        .unwrap_or(GATEWAY_HTTPS_PORT)
}

/// The HTTPS ports from [`GATEWAY_HTTPS_PORT`] up that nothing uses in
/// `status`, as [`gateway_https_port`] says.
fn free_https_ports(status: &Value) -> impl Iterator<Item = u16> {
    let used: HashSet<u16> = foreground(status)
        .chain([status])
        .flat_map(used_ports)
        .collect();
    (GATEWAY_HTTPS_PORT..=u16::MAX).filter(move |port| !used.contains(port))
}

/// What each foreground `tailscale serve` in `status` serves, a
/// configuration as the background one.
fn foreground(status: &Value) -> impl Iterator<Item = &Value> {
    let sessions = status["Foreground"].as_object().into_iter();
    sessions.flat_map(|sessions| sessions.values())
}

/// The ports `config` uses itself, on any name and in any way.
fn used_ports(config: &Value) -> impl Iterator<Item = u16> {
    ["TCP", "Web", "AllowFunnel"]
        .into_iter()
        .filter_map(|part| config[part].as_object())
        .flatten()
        .filter(|(_, value)| **value != Value::Bool(false))
        // `<port>`, or `<host>:<port>`.
        .filter_map(|(name, _)| name.rsplit(':').next()?.parse().ok())
}

/// Where `status` publishes each of the preview gateway's `listeners`, as
/// [`gateway_route`] reads it; those with no route each to be published on
/// another free HTTPS port.
pub fn gateway_routes(status: &Value, listeners: &[u16], host: &str) -> Vec<GatewayRoute> {
    let mut free = free_https_ports(status);
    listeners
        .iter()
        .map(|listener| match gateway_route(status, *listener, host) {
            GatewayRoute::Missing { https } => GatewayRoute::Missing {
                https: free.next().unwrap_or(https),
            },
            route => route,
        })
        .collect()
}

/// The HTTPS ports whose `/` `status` sends to loopback `port`, on any name
/// and in whatever way, lowest first, each with whether it serves nothing
/// else, so turning it off turns off only that.
pub fn https_ports_to(status: &Value, port: u16) -> Vec<(u16, bool)> {
    let web = status["Web"].as_object().into_iter().flatten();
    // Each port's routes, and whether one of them is that.
    let mut ports: BTreeMap<u16, (usize, bool)> = BTreeMap::new();
    for (name, server) in web {
        if let Some(https) = name.rsplit(':').next().and_then(|https| https.parse().ok()) {
            let (routes, reaches) = ports.entry(https).or_default();
            *routes += server["Handlers"]
                .as_object()
                .map_or(0, |routes| routes.len());
            *reaches |= gateway_root(server, port);
        }
    }
    ports
        .into_iter()
        .filter(|(_, (_, reaches))| *reaches)
        .map(|(https, (routes, _))| (https, routes == 1))
        .collect()
}

/// Where a `tailscale serve` configuration publishes the preview gateway,
/// as [`gateway_route`] reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GatewayRoute {
    /// At `https://<host>:<port>`: this node's name, and the HTTPS port,
    /// never phone access's.
    Published { host: String, port: u16 },
    /// No route on this node's name proxies `/` to it, but perhaps on phone
    /// access's port; `https`, the port to publish it on
    /// ([`gateway_https_port`]).
    Missing { https: u16 },
    /// A foreground `tailscale serve` has HTTPS port `https`, where it is
    /// published, or alone publishes it there: nothing is wrong with the
    /// route, once that one stops.
    Foreground { https: u16 },
    /// One does, but not as its only handler, not as HTTPS, or through
    /// Funnel; or the configuration can't be read.
    Unsafe,
}

impl GatewayRoute {
    /// `https://<host>:<port>` (no path) when published.
    pub fn url(&self) -> Option<String> {
        match self {
            Self::Published { host, port } => Some(format!("https://{host}:{port}")),
            Self::Missing { .. } | Self::Foreground { .. } | Self::Unsafe => None,
        }
    }

    /// The command that publishes the gateway on loopback `gateway`: on the
    /// HTTPS port it is published on, else on the one suggested. None when
    /// [`Self::Unsafe`] or [`Self::Foreground`]: publishing it again would
    /// leave there what makes it so.
    pub fn command(&self, gateway: u16) -> Option<String> {
        let https = match self {
            Self::Published { port, .. } => port,
            Self::Missing { https } => https,
            Self::Foreground { .. } | Self::Unsafe => return None,
        };
        Some(format!(
            "tailscale serve --bg --https={https} http://127.0.0.1:{gateway}"
        ))
    }
}

/// What there is to do for the preview gateway's `listeners` to be
/// published, each where [`gateway_routes`] says.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct GatewaySetup {
    /// The URLs (no path) of those published already.
    pub published: Vec<String>,
    /// The command that is enough for links to open; none once one is
    /// published, nor when none can be.
    pub start: Option<String>,
    /// The commands of the others, each only for one more page open at once.
    pub more: Vec<String>,
    /// The listeners reached by a route that isn't safe
    /// ([`GatewayRoute::Unsafe`]).
    pub unsafe_routes: Vec<u16>,
    /// The HTTPS ports a foreground `tailscale serve` has
    /// ([`GatewayRoute::Foreground`]).
    pub foreground: Vec<u16>,
}

impl GatewaySetup {
    pub fn new(listeners: &[u16], routes: &[GatewayRoute]) -> Self {
        let mut setup = Self::default();
        for (listener, route) in listeners.iter().zip(routes) {
            match route {
                GatewayRoute::Published { .. } => setup.published.extend(route.url()),
                GatewayRoute::Missing { .. } => setup.more.extend(route.command(*listener)),
                GatewayRoute::Foreground { https } => setup.foreground.push(*https),
                GatewayRoute::Unsafe => setup.unsafe_routes.push(*listener),
            }
        }
        if setup.published.is_empty() && !setup.more.is_empty() {
            setup.start = Some(setup.more.remove(0));
        }
        setup
    }
}

/// Whether `tailscale serve` can publish the preview gateway with phone
/// access behind `proxy`: the gateway listens on loopback, has no public
/// hosts of its own, and who asks is named by no other header than
/// Tailscale's.
pub fn serve_publishes_gateway(proxy: &WebProxy) -> bool {
    proxy.gateway_hosts().is_empty()
        && proxy
            .bind
            .is_none_or(|address| address.to_canonical().is_loopback())
        && proxy
            .identity_header
            .as_ref()
            .is_none_or(|header| header.eq_ignore_ascii_case("Tailscale-User-Login"))
}

/// Where the background `tailscale serve` configuration `status` (`tailscale
/// serve status --json`) publishes the preview gateway listening on loopback
/// `gateway`, on this node's current MagicDNS name `host` (no trailing dot):
/// the lowest HTTPS port whose `/` proxies to the gateway's root
/// (`[http://]<127.0.0.1|localhost|[::1]>:<gateway>[/]`), other than 443,
/// phone access's: its command would replace the gateway there, so one only
/// there is to be published on another. That route must be
/// the gateway's alone (its only handler `/`, nothing but `Proxy`), served
/// as HTTPS (its port's `TCP` entry only `{"HTTPS":true}`) and not through
/// Funnel; else [`GatewayRoute::Unsafe`]. A foreground `tailscale serve`
/// takes over the HTTPS ports it uses while it runs: on that one, or alone
/// publishing the gateway, it is [`GatewayRoute::Foreground`]; on any other
/// it is no matter. A route on another name (left from before a
/// rename), another port or a path is none. Like the phone's route, it
/// describes configuration, not reachability.
pub fn gateway_route(status: &Value, gateway: u16, host: &str) -> GatewayRoute {
    let route = background_route(status, gateway, host);
    let taken = match &route {
        GatewayRoute::Published { port, .. } => foreground(status)
            .flat_map(used_ports)
            .find(|used| used == port),
        GatewayRoute::Missing { .. } => foreground(status)
            .flat_map(|config| https_ports_to(config, gateway))
            .map(|(https, _)| https)
            .find(|https| *https != PHONE_HTTPS_PORT),
        GatewayRoute::Foreground { .. } | GatewayRoute::Unsafe => None,
    };
    taken.map_or(route, |https| GatewayRoute::Foreground { https })
}

/// [`gateway_route`], whatever foreground `tailscale serve` runs.
fn background_route(status: &Value, gateway: u16, host: &str) -> GatewayRoute {
    let Some(config) = status.as_object() else {
        return GatewayRoute::Unsafe;
    };
    if config.get("Foreground").is_some_and(|v| !v.is_object()) {
        return GatewayRoute::Unsafe;
    }
    let missing = || GatewayRoute::Missing {
        https: gateway_https_port(status),
    };
    let Some(web) = config.get("Web") else {
        return missing();
    };
    let Some(web) = web.as_object() else {
        return GatewayRoute::Unsafe;
    };
    let lowest = web
        .iter()
        .filter(|(_, server)| gateway_root(server, gateway))
        .filter_map(|(host_port, server)| {
            let (name, port) = host_port.rsplit_once(':')?;
            if !name.eq_ignore_ascii_case(host) {
                return None;
            }
            Some((port.parse::<u16>().ok()?, port, server))
        })
        .filter(|(number, ..)| *number != PHONE_HTTPS_PORT)
        .min_by_key(|(number, ..)| *number);
    let Some((number, port, server)) = lowest else {
        return missing();
    };
    let only_root = server
        .get("Handlers")
        .and_then(Value::as_object)
        .is_some_and(|handlers| handlers.len() == 1)
        && server
            .pointer("/Handlers/~1")
            .and_then(Value::as_object)
            .is_some_and(|handler| handler.len() == 1);
    let https = config
        .get("TCP")
        .and_then(|tcp| tcp.get(port))
        .and_then(Value::as_object)
        .is_some_and(|tcp| tcp.len() == 1 && tcp.get("HTTPS") == Some(&Value::Bool(true)));
    let funnel = config.get("AllowFunnel").is_some_and(|funnel| {
        funnel.as_object().is_none_or(|funnel| {
            funnel.iter().any(|(name, value)| {
                !value.is_boolean()
                    || (value.as_bool() == Some(true)
                        && name.eq_ignore_ascii_case(&format!("{host}:{port}")))
            })
        })
    });
    if number == 0 || number.to_string() != port || !only_root || !https || funnel {
        return GatewayRoute::Unsafe;
    }
    GatewayRoute::Published {
        host: host.to_string(),
        port: number,
    }
}

/// `status` without the web routes that are the preview gateway's alone (only
/// `/`, proxying to one of its [`gateway_ports`]), so the phone's route is verified
/// beside it (the desktop's phone check takes one route per node). What
/// isn't a configuration is returned as it came.
pub fn without_gateway_routes(status: &str, gateway: u16) -> String {
    let Ok(mut config) = serde_json::from_str::<Value>(status) else {
        return status.to_string();
    };
    let Some(web) = config.get_mut("Web").and_then(Value::as_object_mut) else {
        return status.to_string();
    };
    let gateways: Vec<String> = web
        .iter()
        .filter(|(_, server)| {
            gateway_ports(gateway).any(|port| gateway_root(server, port))
                && server["Handlers"].as_object().map(|h| h.len()) == Some(1)
        })
        .map(|(name, _)| name.clone())
        .collect();
    let ports: Vec<String> = gateways
        .iter()
        .filter_map(|name| Some(name.rsplit_once(':')?.1.to_string()))
        .collect();
    for name in &gateways {
        web.remove(name);
    }
    // Its port's TCP entry goes with it, unless another route still uses it.
    let kept: Vec<String> = web
        .keys()
        .filter_map(|name| Some(name.rsplit_once(':')?.1.to_string()))
        .collect();
    if let Some(tcp) = config.get_mut("TCP").and_then(Value::as_object_mut) {
        for port in ports.iter().filter(|port| !kept.contains(port)) {
            tcp.remove(port);
        }
    }
    config.to_string()
}

/// Whether a web route's `/` proxies to the preview gateway's root on
/// loopback `gateway`: `[http://]<loopback>:<gateway>[/]`.
fn gateway_root(server: &Value, gateway: u16) -> bool {
    let Some(proxy) = server.pointer("/Handlers/~1/Proxy").and_then(Value::as_str) else {
        return false;
    };
    let proxy = proxy.strip_prefix("http://").unwrap_or(proxy);
    let proxy = proxy.strip_suffix('/').unwrap_or(proxy);
    proxy.rsplit_once(':').is_some_and(|(host, port)| {
        ["127.0.0.1", "localhost", "[::1]"].contains(&host) && port.parse::<u16>() == Ok(gateway)
    })
}

fn read_status(command: &mut Command) -> Option<String> {
    let deadline = Instant::now() + TIMEOUT;
    let mut child = command
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;
    crate::job::contain(&child);
    let result = (|| {
        let status = read_pipe(child.stdout.take()?, deadline)?;
        loop {
            let remaining = deadline.checked_duration_since(Instant::now())?;
            if let Some(exit) = child.try_wait().ok()? {
                return exit.success().then_some(status);
            }
            std::thread::sleep(remaining.min(Duration::from_millis(10)));
        }
    })();
    if result.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

// Own the read end in this thread. Returning, including on timeout, closes it
// even if a descendant of the CLI still holds an inherited writer open.
fn read_pipe(mut pipe: impl ProbePipe, deadline: Instant) -> Option<String> {
    let mut output = Vec::new();
    let mut chunk = [0; 8192];
    loop {
        let remaining = deadline.checked_duration_since(Instant::now())?;
        let limit = chunk.len().min(LIMIT + 1 - output.len());
        match pipe.read_ready(&mut chunk[..limit]) {
            Ok(0) => return String::from_utf8(output).ok(),
            Ok(n) => {
                output.extend_from_slice(&chunk[..n]);
                if output.len() > LIMIT {
                    return None;
                }
            }
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                std::thread::sleep(remaining.min(Duration::from_millis(10)));
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
}

trait ProbePipe {
    fn read_ready(&mut self, buffer: &mut [u8]) -> io::Result<usize>;
}

#[cfg(unix)]
impl<T: Read + std::os::fd::AsFd> ProbePipe for T {
    fn read_ready(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        use std::os::fd::AsRawFd as _;
        let mut fd = libc::pollfd {
            fd: self.as_fd().as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one initialized pollfd is valid for this call. Only this
        // function owns the read end, so readable data cannot be consumed by
        // another reader between poll and read. HUP is also readable (EOF).
        match unsafe { libc::poll(&mut fd, 1, 0) } {
            -1 => Err(io::Error::last_os_error()),
            0 => Err(io::ErrorKind::WouldBlock.into()),
            _ if fd.revents & (libc::POLLIN | libc::POLLHUP) != 0 => self.read(buffer),
            _ => Err(io::Error::other("phone probe pipe is not readable")),
        }
    }
}

#[cfg(windows)]
impl<T: Read + std::os::windows::io::AsHandle> ProbePipe for T {
    fn read_ready(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        use std::os::windows::io::AsRawHandle as _;
        use windows::Win32::Foundation::{ERROR_BROKEN_PIPE, HANDLE};
        use windows::Win32::System::Pipes::PeekNamedPipe;

        let mut available = 0;
        let handle = HANDLE(self.as_handle().as_raw_handle());
        // SAFETY: the handle remains open via self, and the only written
        // pointer is to the initialized u32. Only this function reads the pipe.
        match unsafe { PeekNamedPipe(handle, None, 0, None, Some(&mut available), None) } {
            Ok(()) if available == 0 => Err(io::ErrorKind::WouldBlock.into()),
            Ok(()) => {
                let count = buffer.len().min(available as usize);
                self.read(&mut buffer[..count])
            }
            Err(err) if err.code() == ERROR_BROKEN_PIPE.to_hresult() => Ok(0),
            Err(err) => Err(io::Error::other(err)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::{self, Write};

    const HOST: &str = "studio.example.ts.net";
    const PHONE: &str = "http://127.0.0.1:47472/prefix";

    /// The phone's route on 443 and the gateway's on 8444, as the two
    /// `tailscale serve --bg` commands leave them.
    fn both() -> Value {
        json!({
            "TCP": {"443": {"HTTPS": true}, "8444": {"HTTPS": true}},
            "Web": {
                "studio.example.ts.net:443": {"Handlers": {"/": {"Proxy": PHONE}}},
                "studio.example.ts.net:8444":
                    {"Handlers": {"/": {"Proxy": "http://127.0.0.1:47474"}}}
            }
        })
    }

    fn published(port: u16) -> GatewayRoute {
        GatewayRoute::Published {
            host: HOST.into(),
            port,
        }
    }

    #[test]
    fn the_gateway_route_is_found_on_this_node_by_its_loopback_port() {
        let route = |status: &Value| gateway_route(status, 47474, HOST);
        assert_eq!(route(&both()), published(8444));
        // The node's name in any case.
        assert_eq!(
            gateway_route(&both(), 47474, "Studio.Example.ts.net"),
            GatewayRoute::Published {
                host: "Studio.Example.ts.net".into(),
                port: 8444
            }
        );
        // `localhost`, `[::1]`, no scheme and a trailing slash reach it too;
        // the lowest port wins.
        let on = |entries: Value, tcp: Value| json!({"TCP": tcp, "Web": entries});
        let proxy = |to: &str| json!({"Handlers": {"/": {"Proxy": to}}});
        assert_eq!(
            route(&on(
                json!({"studio.example.ts.net:8446": proxy("http://localhost:47474/")}),
                json!({"8446": {"HTTPS": true}})
            )),
            published(8446)
        );
        assert_eq!(
            route(&on(
                json!({
                    "studio.example.ts.net:9000": proxy("http://[::1]:47474"),
                    "studio.example.ts.net:8445": proxy("127.0.0.1:47474"),
                }),
                json!({"9000": {"HTTPS": true}, "8445": {"HTTPS": true}})
            )),
            published(8445)
        );
        // 443 is phone access's, whose command would replace it there: not
        // published on it alone, to publish on another; with one on another
        // port too, that one counts.
        let alone = on(
            json!({"studio.example.ts.net:443": proxy("http://127.0.0.1:47474")}),
            json!({"443": {"HTTPS": true}}),
        );
        assert_eq!(route(&alone), GatewayRoute::Missing { https: 8444 });
        assert_eq!(
            route(&alone).command(47474).as_deref(),
            Some("tailscale serve --bg --https=8444 http://127.0.0.1:47474")
        );
        let mut besides = alone;
        besides["TCP"]["9443"] = json!({"HTTPS": true});
        besides["Web"]["studio.example.ts.net:9443"] = proxy("http://127.0.0.1:47474");
        assert_eq!(route(&besides), published(9443));
    }

    #[test]
    fn a_missing_or_unsafe_gateway_route_says_which() {
        let route = |status: &Value| gateway_route(status, 47474, HOST);
        // None at all, only the phone's, another port, a path, the gateway
        // under a path, or another node's name: no route.
        let mut phone_only = both();
        phone_only["Web"]
            .as_object_mut()
            .unwrap()
            .remove("studio.example.ts.net:8444");
        let at = |proxy: Value| json!({"TCP": {"8444": {"HTTPS": true}}, "Web": {"studio.example.ts.net:8444": proxy}});
        for status in [
            json!({}),
            json!({"TCP": {}, "Web": {}}),
            phone_only,
            at(json!({"Handlers": {"/": {"Proxy": "http://127.0.0.1:47475"}}})),
            at(json!({"Handlers": {"/app": {"Proxy": "http://127.0.0.1:47474"}}})),
            at(json!({"Handlers": {"/": {"Proxy": "http://127.0.0.1:47474/sub"}}})),
            at(json!({"Handlers": {"/": {"Proxy": "http://10.0.0.1:47474"}}})),
            json!({"TCP": {"8444": {"HTTPS": true}}, "Web": {"old.example.ts.net:8444":
                {"Handlers": {"/": {"Proxy": "http://127.0.0.1:47474"}}}}}),
        ] {
            let https = gateway_https_port(&status);
            assert_eq!(route(&status), GatewayRoute::Missing { https }, "{status}");
        }
        // Public through Funnel, plain HTTP, no TCP entry, more handlers
        // than the root, more than `Proxy`, or what can't be read: unsafe.
        let mut funnel = both();
        funnel["AllowFunnel"] = json!({"studio.example.ts.net:8444": true});
        let mut odd_funnel = both();
        odd_funnel["AllowFunnel"] = json!({"other.example.ts.net:1": "yes"});
        let mut plain = both();
        plain["TCP"]["8444"] = json!({"HTTP": true});
        let mut no_tcp = both();
        no_tcp["TCP"].as_object_mut().unwrap().remove("8444");
        let mut extra = both();
        extra["Web"]["studio.example.ts.net:8444"]["Handlers"]["/x"] =
            json!({"Proxy": "http://127.0.0.1:1"});
        let mut wider = both();
        wider["Web"]["studio.example.ts.net:8444"]["Handlers"]["/"]["Text"] = json!("hi");
        let mut foreground = both();
        foreground["Foreground"] = json!([]);
        // One to turn off, whatever covers it meanwhile.
        let mut covered = plain.clone();
        covered["Foreground"] = json!({"abc": both()});
        for status in [
            funnel,
            odd_funnel,
            plain,
            no_tcp,
            extra,
            wider,
            foreground,
            covered,
            json!([]),
            json!({"Web": []}),
        ] {
            assert_eq!(route(&status), GatewayRoute::Unsafe, "{status}");
        }
        // Funnel on another route, or off on this one, is no matter.
        let mut elsewhere = both();
        elsewhere["AllowFunnel"] =
            json!({"studio.example.ts.net:443": true, "studio.example.ts.net:8444": false});
        assert_eq!(route(&elsewhere), published(8444));
    }

    /// A foreground `tailscale serve` takes over the HTTPS ports it uses: it
    /// matters only on the gateway's, or when it alone serves the gateway.
    #[test]
    fn a_foreground_serve_matters_only_on_the_gateways_https_port() {
        let route = |foreground: Value| {
            let mut status = both();
            status["Foreground"] = foreground;
            gateway_route(&status, 47474, HOST)
        };
        let https = json!({"HTTPS": true});
        let web = json!({"Handlers": {"/": {"Proxy": "http://127.0.0.1:3000"}}});
        for elsewhere in [
            json!({}),
            json!({"abc": {}}),
            json!({"abc": {"TCP": {"443": https}, "Web": {"studio.example.ts.net:443": web}}}),
            json!({"abc": {"TCP": {"8443": https}}, "def": {"TCP": {"18444": https}}}),
            json!({"abc": {"AllowFunnel": {"studio.example.ts.net:8444": false}}}),
        ] {
            assert_eq!(route(elsewhere.clone()), published(8444), "{elsewhere}");
        }
        let covered = GatewayRoute::Foreground { https: 8444 };
        for on_it in [
            json!({"abc": {}, "def": {"TCP": {"8444": https}}}),
            json!({"abc": {"Web": {"studio.example.ts.net:8444": web}}}),
            json!({"abc": {"AllowFunnel": {"studio.example.ts.net:8444": true}}}),
            json!({"abc": both()}),
        ] {
            assert_eq!(route(on_it.clone()), covered, "{on_it}");
        }
        assert_eq!((covered.url(), covered.command(47474)), (None, None));
        // Nothing else publishes it.
        let only = json!({"Foreground": {"abc": both()}});
        assert_eq!(gateway_route(&only, 47474, HOST), covered);
        assert_eq!(
            gateway_routes(&only, &[47474, 47475], HOST),
            [covered, GatewayRoute::Missing { https: 8445 }]
        );
    }

    #[test]
    fn the_gateway_route_says_its_url_and_the_command_that_publishes_it() {
        assert_eq!(
            published(8444).url().as_deref(),
            Some("https://studio.example.ts.net:8444")
        );
        assert_eq!(GatewayRoute::Missing { https: 8444 }.url(), None);
        assert_eq!(GatewayRoute::Unsafe.url(), None);
        assert_eq!(
            published(9443).command(47474).as_deref(),
            Some("tailscale serve --bg --https=9443 http://127.0.0.1:47474")
        );
        assert_eq!(
            GatewayRoute::Missing { https: 8445 }
                .command(5000)
                .as_deref(),
            Some("tailscale serve --bg --https=8445 http://127.0.0.1:5000")
        );
        // Publishing it again would leave there what makes it unsafe.
        assert_eq!(GatewayRoute::Unsafe.command(47474), None);
    }

    /// 8444, or the next port up nothing uses, so the command replaces no
    /// other route: whatever is served there, on any name, in a foreground
    /// session too.
    #[test]
    fn the_suggested_https_port_is_one_nothing_uses() {
        let https = json!({"HTTPS": true});
        let web = json!({"Handlers": {"/": {"Proxy": PHONE}}});
        for (status, port) in [
            (json!({}), 8444),
            (json!([]), 8444),
            (
                json!({"TCP": {"443": https}, "Web": {"studio.example.ts.net:443": web}}),
                8444,
            ),
            // Below it, or above with it free.
            (json!({"TCP": {"8443": https, "8445": https}}), 8444),
            (both(), 8445),
            (
                json!({"TCP": {"8444": {"TCPForward": "127.0.0.1:22"}}}),
                8445,
            ),
            (json!({"Web": {"old.example.ts.net:8444": web}}), 8445),
            (
                json!({"AllowFunnel": {"studio.example.ts.net:8444": true}}),
                8445,
            ),
            (
                json!({"AllowFunnel": {"studio.example.ts.net:8444": false}}),
                8444,
            ),
            (
                json!({"TCP": {"8444": https, "8445": https}, "Foreground":
                    {"abc": {"TCP": {"8446": https}}}}),
                8447,
            ),
        ] {
            assert_eq!(gateway_https_port(&status), port, "{status}");
        }
    }

    /// Each listener by its own port; those not published each on another
    /// free HTTPS port, so the commands don't replace one another.
    #[test]
    fn each_listener_is_published_on_an_https_port_of_its_own() {
        let four: Vec<u16> = gateway_ports(47474).collect();
        assert_eq!(four, [47474, 47475, 47476, 47477]);
        assert_eq!(gateway_ports(65534).last(), Some(65535));
        let mut status = both();
        status["TCP"]["8446"] = json!({"HTTPS": true});
        let missing = |https| GatewayRoute::Missing { https };
        assert_eq!(
            gateway_routes(&status, &four, HOST),
            [published(8444), missing(8445), missing(8447), missing(8448)]
        );
    }

    /// The first that can be published is enough; once one is, the rest are
    /// only for more pages. What is published, or can't safely be, gives no
    /// command.
    #[test]
    fn the_setup_says_which_command_is_enough_and_which_are_for_more_pages() {
        let four: Vec<u16> = gateway_ports(47474).collect();
        let setup = |status: &Value| GatewaySetup::new(&four, &gateway_routes(status, &four, HOST));
        let command = |https: u16, port: u16| {
            format!("tailscale serve --bg --https={https} http://127.0.0.1:{port}")
        };
        // Only the phone's: its port is in no command.
        let mut status = both();
        status["TCP"].as_object_mut().unwrap().remove("8444");
        status["Web"]
            .as_object_mut()
            .unwrap()
            .remove("studio.example.ts.net:8444");
        assert_eq!(
            setup(&status),
            GatewaySetup {
                start: Some(command(8444, 47474)),
                more: vec![
                    command(8445, 47475),
                    command(8446, 47476),
                    command(8447, 47477)
                ],
                ..Default::default()
            }
        );
        // One published, and 8445 serving something else.
        let mut status = both();
        status["TCP"]["8445"] = json!({"TCPForward": "127.0.0.1:22"});
        assert_eq!(
            setup(&status),
            GatewaySetup {
                published: vec!["https://studio.example.ts.net:8444".into()],
                more: vec![
                    command(8446, 47475),
                    command(8447, 47476),
                    command(8448, 47477)
                ],
                ..Default::default()
            }
        );
        // The first can't be, so another is where to start.
        let mut public = both();
        public["AllowFunnel"] = json!({"studio.example.ts.net:8444": true});
        let said = setup(&public);
        assert_eq!(said.unsafe_routes, [47474]);
        assert_eq!(said.start, Some(command(8445, 47475)));
        assert_eq!(said.more.len(), 2);
        let mut taken = both();
        taken["Foreground"] = json!({"abc": {"TCP": {"8444": {"HTTPS": true}}}});
        let said = setup(&taken);
        assert_eq!((said.published, said.foreground), (vec![], vec![8444]));
        // What can't be read gives no command.
        assert_eq!(
            setup(&json!([])),
            GatewaySetup {
                unsafe_routes: four.clone(),
                ..Default::default()
            }
        );
    }

    /// As the server's `phone-url` says it, which gives no command there.
    #[test]
    fn serve_publishes_the_gateway_only_with_no_proxy_of_the_owners() {
        let header = |name: &str| WebProxy {
            identity_header: Some(name.into()),
            owner: Some("me@example.com".into()),
            ..Default::default()
        };
        let bound = |address: &str| WebProxy {
            bind: Some(address.parse().unwrap()),
            ..Default::default()
        };
        for proxy in [
            WebProxy::default(),
            header("tailscale-user-login"),
            bound("127.0.0.1"),
            bound("::1"),
            // Phone access's public name says nothing of links.
            WebProxy {
                host: Some("phone.example.com".into()),
                ..Default::default()
            },
        ] {
            assert!(serve_publishes_gateway(&proxy), "{proxy:?}");
        }
        for proxy in [
            header("Cf-Access-Authenticated-User-Email"),
            bound("192.168.1.10"),
            WebProxy {
                gateway_host: Some("links.example.com".into()),
                ..Default::default()
            },
        ] {
            assert!(!serve_publishes_gateway(&proxy), "{proxy:?}");
        }
    }

    /// Every HTTPS port that sends its root to a loopback port, phone
    /// access's and one with more routes too.
    #[test]
    fn the_https_ports_that_reach_a_port_are_all_found() {
        let mut status = both();
        assert_eq!(https_ports_to(&status, 47474), [(8444, true)]);
        assert_eq!(https_ports_to(&status, 47475), []);
        // One with a route more, and one that another name uses too.
        let root = json!({"Proxy": "http://localhost:47474/"});
        status["Web"]["studio.example.ts.net:443"] =
            json!({"Handlers": {"/": root, "/x": {"Text": "x"}}});
        status["Web"]["old.example.ts.net:9000"] = json!({"Handlers": {"/": root}});
        status["Web"]["studio.example.ts.net:9000"] = json!({"Handlers": {"/": {"Text": "x"}}});
        assert_eq!(
            https_ports_to(&status, 47474),
            [(443, false), (8444, true), (9000, false)]
        );
        assert_eq!(https_ports_to(&json!([]), 47474), []);
    }

    #[test]
    fn only_routes_that_are_the_gateway_s_alone_are_left_out() {
        let status = both().to_string();
        let left: Value = serde_json::from_str(&without_gateway_routes(&status, 47474)).unwrap();
        assert_eq!(
            left,
            json!({
                "TCP": {"443": {"HTTPS": true}},
                "Web": {"studio.example.ts.net:443": {"Handlers": {"/": {"Proxy": PHONE}}}}
            })
        );
        // Those of its other three listeners too.
        let mut four = both();
        for (https, port) in [(8445, 47475), (8446, 47476), (9000, 47477)] {
            four["TCP"][https.to_string()] = json!({"HTTPS": true});
            four["Web"][format!("studio.example.ts.net:{https}")] =
                json!({"Handlers": {"/": {"Proxy": format!("http://127.0.0.1:{port}")}}});
        }
        let four = without_gateway_routes(&four.to_string(), 47474);
        assert_eq!(serde_json::from_str::<Value>(&four).unwrap(), left);
        // Another gateway port, or a route with more than the gateway's
        // root: kept, with its port's TCP entry.
        let kept = |status: &str, gateway| {
            serde_json::from_str::<Value>(&without_gateway_routes(status, gateway)).unwrap()
        };
        assert_eq!(kept(&status, 47475), both());
        let mut extra = both();
        extra["Web"]["studio.example.ts.net:8444"]["Handlers"]["/x"] =
            json!({"Proxy": "http://127.0.0.1:1"});
        assert_eq!(kept(&extra.to_string(), 47474), extra);
        // A port another route still uses keeps its TCP entry.
        let mut shared = both();
        shared["Web"]["other.example.ts.net:8444"] = json!({"Handlers": {"/": {"Proxy": PHONE}}});
        assert_eq!(kept(&shared.to_string(), 47474)["TCP"], both()["TCP"]);
        // What isn't a configuration passes as it came.
        assert_eq!(without_gateway_routes("not json", 47474), "not json");
        assert_eq!(without_gateway_routes("[]", 47474), "[]");
    }

    /// The macOS app's binary is GUI and CLI in one, and prints JSON only
    /// when told to be the CLI.
    #[cfg(unix)]
    #[test]
    fn the_tailscale_program_is_asked_to_be_a_cli() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = std::env::temp_dir().join(format!("pi-rpc-tailscale-cli-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let program = dir.join("Tailscale");
        std::fs::write(
            &program,
            "#!/bin/sh\n[ \"$TAILSCALE_BE_CLI\" = 1 ] && printf '%s' \"$*\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let said = ask(&program, &ARGS);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(said.as_deref(), Some("serve status --json"));
    }

    #[test]
    fn phone_serve_timeout_closes_reader_while_inherited_writer_is_open() {
        let (reader, mut inherited_writer) = io::pipe().unwrap();
        let deadline = Instant::now() + Duration::from_millis(50);
        assert_eq!(read_pipe(reader, deadline), None);
        assert_eq!(
            inherited_writer
                .write_all(b"still open")
                .unwrap_err()
                .kind(),
            io::ErrorKind::BrokenPipe
        );
    }

    #[test]
    fn phone_serve_reads_and_closes_normal_stdout() {
        let (reader, mut writer) = io::pipe().unwrap();
        writer.write_all(b"{}").unwrap();
        drop(writer);
        assert_eq!(
            read_pipe(reader, Instant::now() + TIMEOUT).as_deref(),
            Some("{}")
        );
    }
}
