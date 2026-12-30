//! `gentle-shell-server`: Gentle Shell's agent sessions on a machine without
//! a desktop, as Rex's server keeps terminals. The server starts each
//! session's `gentle-shell --mode rpc`, keeps it running whether or not a
//! client is connected, and serves the session relay
//! (`pi_rpc::remote::relay`) on a local socket only its owner can open.
//! A session with nothing to do can be put to sleep (`hibernate`, `host.rs`
//! `Server::hibernate`): its agent stops, its MCP servers with it, and it
//! stays listed, asleep, saved as such, until a client attaches to it or
//! writes to it, which starts the agent again on its own conversation.
//! Other machines reach it over SSH: Gentle Shell Desktop runs
//! `ssh HOST gentle-shell-server stdio`, which joins this socket, starting
//! the server when none runs. With `--tailnet`, or switched on from this
//! machine, it also listens on the machine's Tailscale addresses, for its
//! owner (`tailnet.rs`). Made host, it keeps the owner's machine list
//! (`role.rs`), keeps those machines connected (`hub.rs`) and, with
//! `--web`, serves the phone on loopback for `tailscale serve`, or on
//! one address for the owner's own reverse proxy (`web.rs`), and beside it
//! the gateway that opens links to what projects serve on this machine
//! (`gateway.rs`). For its owner it opens byte streams to this machine's own
//! ports (`tcp.rs`). From a
//! terminal, `list` names its sessions and `rpc <id>` speaks Pi's RPC
//! protocol for one of them (`rpc.rs`).
//!
//! ```text
//! gentle-shell-server run [OPTIONS]      serve in the foreground (systemd runs this)
//! gentle-shell-server start [OPTIONS]    serve in the background, unless one serves
//! gentle-shell-server stop               stop the server and its sessions
//! gentle-shell-server status             whether one serves, and its sessions
//! gentle-shell-server phone-url          how the phone reaches this machine and its pages
//! gentle-shell-server link PORT [PATH] [--machine=ID] [--replace=[ID:]PORT]
//!                                        a link to a page this machine serves, or
//!                                        another of its list
//! gentle-shell-server stdio              bridge stdin and stdout to the server (SSH)
//! gentle-shell-server list [--json]      this machine's sessions
//! gentle-shell-server rpc <id>           one session in Pi's RPC protocol, on stdin and stdout
//! gentle-shell-server install [OPTIONS]  start at boot and keep running logged out
//! gentle-shell-server uninstall          undo install
//! gentle-shell-server version
//! ```

mod activations;
mod assignments;
mod bots;
mod bridge;
mod earlier;
mod engram;
mod exec;
mod files;
mod gateway;
mod history;
mod host;
mod hub;
mod images;
mod intercom;
mod local;
mod login;
mod notify;
mod pages_found;
mod pairing;
mod paths;
#[cfg(unix)]
mod previews;
mod push;
mod role;
mod rpc;
mod saved;
mod scene;
mod service;
mod tailnet;
mod tcp;
#[cfg(unix)]
mod terminal;
mod theme;
mod uploads;
mod web;

use std::process::ExitCode;

use pi_rpc::remote::relay::PageAt;

const VERSION: &str = env!("CARGO_PKG_VERSION");

const USAGE: &str = "\
gentle-shell-server: Gentle Shell's agent sessions on a machine without a desktop

Usage: gentle-shell-server <command> [options]

Commands:
  run        Serve in the foreground (what a service manager runs)
  start      Serve in the background, unless a server already runs
  stop       Stop the server and every session it runs
  status     Say whether a server runs, and list its sessions
  phone-url  Print the `tailscale serve` command that puts phone access on
             your tailnet (with its secret path), and the address to open
             on your phone; then, while links are shared, where links to
             this machine's pages open, or what to do to publish them, or
             why they aren't available; or why the phone can't reach this
             machine
  link PORT [PATH] [--machine=ID] [--replace=[ID:]PORT]
             Print a link that opens, on another device of yours, what this
             machine serves on PORT (at PATH, / by default); it opens once,
             within a minute; or why there is none: links aren't shared or
             published, nothing answers on the port, or it is one of this
             machine's own services.
             With --machine, what another machine of this host's list
             serves there, reached by SSH or Tailscale: ID as you added it
             (ssh://me@box, tailscale://box.tailnet.ts.net:47471)
             Each address you published (phone-url) keeps one page open;
             with only one, the new page takes its place; with more, all
             taken, it lists them, and --replace says which gives its up:
             its PORT, or ID:PORT when two machines have that port open
             (ID is `this` for this machine)
  stdio      Bridge stdin and stdout to the server, starting it if needed;
             Gentle Shell Desktop runs this over SSH
  list       List this machine's sessions: id, state, title, folder
             (--json: a JSON array)
  rpc <id>   Speak Pi's RPC protocol (JSONL) on stdin and stdout for the
             session <id>, as one more client, starting the server if
             needed; end of input or Ctrl+C detaches, the agent runs on.
             From another machine: ssh HOST gentle-shell-server rpc <id>
  install    Start the server with this machine or session, and now, with
             the options given (systemd, launchd, or the Windows Run key)
  uninstall  Undo install
  version    Print the version

Options (run, start, install):
  --tailnet[=PORT]            Also listen on this machine's Tailscale addresses
                              (port 47471 by default); only the Tailscale user
                              who owns this machine gets in
  --tailnet-allow-identified  Let in anyone Tailscale identifies (needed on a
                              tagged machine); your tailnet's access rules
                              decide who reaches the port
  --web[=PORT]                While this machine is the host, serve phone access
                              on 127.0.0.1 (port 47472 by default), to put
                              behind `tailscale serve` (secret path); only this
                              machine's owner in Tailscale gets in
  --web-local                 Also serve requests that don't come through
                              tailscale serve (testing on this machine); does
                              nothing once --web-identity-header is set
  --web-bind=ADDRESS          Listen on this one address (not a wildcard)
                              instead of loopback, for your own reverse proxy
  --web-trusted-proxy=IP|CIDR Serve this proxy besides this machine (repeat);
                              needed with a --web-bind other than loopback
  --web-identity-header=NAME  The header your proxy names the signed-in user
                              with, instead of Tailscale-User-Login; another
                              header or owner changes the <secret> path
  --web-owner=LOGIN           The login that header must carry
  --web-host=NAME             The public host name your proxy serves it as
                              (phone-url prints https://NAME/<secret>/)
  --web-gateway[=PORT]        Share links between your devices: open on them
                              the pages your agents and projects serve on
                              this machine (port 47474 by default, not phone
                              access's, and the next three, for up to 4 pages
                              at once); needs phone access, and lets in only
                              whom it does; phone-url says how to publish it
  --web-gateway-host=NAME[,NAME...]
                              Behind your own proxy, the public host names
                              links open at: up to 4, one for each page open
                              at once, in the order of the ports above; others
                              than --web-host

Without --tailnet, the server listens on the tailnet when Gentle Shell Desktop
on this machine switched it on (Configuration > Remote access > Reachable from
the tailnet); it keeps that choice across restarts. Phone access is kept the
same way (Configuration > Remote access > Phone access), in
<server state>/web.json: install saves the --web, --web-bind,
--web-trusted-proxy, --web-identity-header, --web-owner, --web-host,
--web-gateway and --web-gateway-host it is given there, not in the service's
command line, so a later change in Gentle Shell Desktop survives a restart;
start passes them to the server it starts, which saves them, and changes
nothing when a server already runs.
Sharing links is kept there too (Configuration > Remote access > Share links
between my devices), off until switched on.

The server listens on its own machine only (a socket in its state folder, or
on Windows a loopback port with a private token). Connect from Gentle Shell
Desktop under Configuration > Remote access > Machines with ssh://user@host,
or tailscale://host with --tailnet.
";

const LINK_USAGE: &str = "usage: gentle-shell-server link PORT [PATH] [--machine=ID] \
                          [--replace=[ID:]PORT]";

fn main() -> ExitCode {
    let command = std::env::args().nth(1).unwrap_or_default();
    let result = match command.as_str() {
        "version" | "--version" | "-V" => {
            println!("gentle-shell-server {VERSION}");
            Ok(())
        }
        "" | "help" | "--help" | "-h" => {
            print!("{USAGE}");
            Ok(())
        }
        other => run(other),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("gentle-shell-server: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(command: &str) -> anyhow::Result<()> {
    let paths = paths::Paths::resolve()?;
    match command {
        "run" => {
            service::drop_forwarded_agent();
            service::use_installed_path();
            #[cfg(unix)]
            service::raise_open_files();
            host::serve(&paths, &options()?)
        }
        "start" => service::start(&paths, &options()?).map(|started| {
            let endpoint = paths.endpoint.display();
            if started {
                println!("started; endpoint {endpoint}");
            } else {
                println!("already running; endpoint {endpoint}");
            }
        }),
        "stop" => service::stop(&paths),
        "status" => service::status(&paths),
        "phone-url" => service::phone_url(&paths),
        "link" => {
            // A path may come as bytes that are no text.
            let given = std::env::args_os().skip(2).map(|given| given.into_string());
            let given: Vec<String> = given
                .collect::<Result<_, _>>()
                .map_err(|_| anyhow::anyhow!(LINK_USAGE))?;
            let (options, given): (Vec<String>, Vec<String>) =
                given.into_iter().partition(|given| given.starts_with("--"));
            let (mut machine, mut replace) = (None, None);
            for option in &options {
                if let Some(id) = option.strip_prefix("--machine=")
                    && !id.is_empty()
                    && machine.is_none()
                {
                    machine = Some(id);
                } else if let Some(page) = option.strip_prefix("--replace=").and_then(page_at)
                    && replace.is_none()
                {
                    replace = Some(page);
                } else {
                    anyhow::bail!(LINK_USAGE);
                }
            }
            let (port, path) = match given.as_slice() {
                [port] => (port, "/"),
                [port, path] => (port, path.as_str()),
                _ => anyhow::bail!(LINK_USAGE),
            };
            let port = port.parse().map_err(|_| anyhow::anyhow!(LINK_USAGE))?;
            service::link(&paths, machine, port, path, replace.as_ref())
        }
        "stdio" => bridge::stdio(&paths),
        "list" => match arguments().as_slice() {
            [] => service::list(&paths, false),
            [json] if json == "--json" => service::list(&paths, true),
            _ => anyhow::bail!("usage: gentle-shell-server list [--json]"),
        },
        "rpc" => match arguments().as_slice() {
            [session] if !session.starts_with('-') => rpc::rpc(&paths, session),
            _ => anyhow::bail!("usage: gentle-shell-server rpc <session id>"),
        },
        "install" => service::install(&paths, &options()?),
        "uninstall" => service::uninstall(&paths),
        other => anyhow::bail!("unknown command {other:?}; see gentle-shell-server help"),
    }
}

/// The page `--replace` names: `PORT`, or `ID:PORT`, the machine's id holding
/// any `:` before the last.
fn page_at(given: &str) -> Option<PageAt> {
    let (machine, port) = match given.rsplit_once(':') {
        Some(("", _)) => return None,
        Some((machine, port)) => (Some(machine.to_string()), port),
        None => (None, given),
    };
    let port = port.parse().ok()?;
    Some(PageAt { machine, port })
}

/// The options after the command.
fn options() -> anyhow::Result<host::Options> {
    host::Options::parse(&arguments())
}

/// What follows the command.
fn arguments() -> Vec<String> {
    std::env::args().skip(2).collect()
}
