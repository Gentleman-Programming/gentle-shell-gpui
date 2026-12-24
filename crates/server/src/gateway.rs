//! Previews: what a project serves on this machine or on another machine of
//! the host's list (a dev server, its HMR WebSocket) for the phone, over
//! plain HTTP/1.1 on loopback (`127.0.0.1`, and `::1` when the machine has
//! it; its port taken by another program on either, it doesn't serve), for
//! `tailscale serve --bg
//! --https=<port> http://127.0.0.1:<gateway port>` to put HTTPS in front of
//! on the owner's tailnet. It serves at the root path, so a page's absolute
//! URLs work without touching the project, on its own port
//! ([`DEFAULT_PORT`], or `--web-gateway=PORT`), and runs exactly while phone
//! access ([`crate::web`]) serves. A connection carries one request after
//! another (HTTP/1.1 keep-alive, so `tailscale serve` needn't open one per
//! request), each read and checked anew, from admission on, exactly as the
//! first was; one that isn't let in is refused and the connection closed.
//!
//! - `GET /__gentle/open?machine=<id>&port=<n>&key=<key>[&path=<abs path>]`:
//!   with the gateway's key (phone access's `api/previews` hands it to the
//!   phone; compared in constant time), choose that preview, kept in the
//!   cookie [`COOKIE`] (`<machine>:<port>:<signature>`, signed with the
//!   key: [`Target::cookie`]), keep the key in the cookie
//!   [`KEY_COOKIE`] (`Secure` too when `X-Forwarded-Proto` says `https`),
//!   and 303 to `path` on it (`/` by default). Without the key, or with
//!   another, 404 before its other parameters are looked at (once let in,
//!   its form and method checked), and nothing is set.
//! - `GET /__gentle/health`: `{"ok":true}`.
//! - `GET /__gentle/picker.js`: the element picker ([`PICKER`]) that lets
//!   the phone comment on an element of a page; it does nothing until the
//!   phone app framing the page asks it to.
//! - Any other path under `/__gentle/` is 404 (another method, 405): never
//!   the preview's.
//! - Everything else goes to the chosen preview, only with the key's cookie
//!   [`KEY_COOKIE`], a WebSocket's too: without it, or with another key,
//!   404 with nothing forwarded and nothing opened (checked once let in and
//!   its `Origin` checked, before its preview is read); 409 when none is
//!   chosen. The preview is the first [`COOKIE`] value the gateway signed
//!   ([`Target::of`], checked in constant time); one it didn't sign is
//!   passed over. Once its preview is chosen, a request that fetches a
//!   service worker ([`fetches_service_worker`]: a `Service-Worker`
//!   header, any value) gets 403 with nothing forwarded and nothing opened:
//!   a worker registered at the gateway's root would see the key in the
//!   phone's next `/__gentle/open`, so a project's service worker never
//!   runs in a preview. A port of this machine ([`crate::hub::THIS`]) is
//!   reached on its loopback; one of another machine the hub follows,
//!   through a stream on one of the hub's few connections to that machine's
//!   server ([`Hub::open_stream`]), which reaches its own loopback. The
//!   request head is rewritten as if made on the preview's machine
//!   ([`forward_head`]): `Host: localhost:<port>`, an `Origin`
//!   `http://localhost:<port>`, no header that says otherwise
//!   (`Tailscale-*`, `X-Forwarded-*`, `Forwarded`), no [`COOKIE`] nor
//!   [`KEY_COOKIE`] (other cookies stay), no `If-None-Match` nor
//!   `If-Modified-Since` on a `GET` or `HEAD` (what the browser stored may
//!   be another preview's; any other method's say when to write, and stay),
//!   nor any its `Connection` names,
//!   and `Connection: close` unless it upgrades (a WebSocket): each request
//!   gets a dev server connection of its own. Its body follows by its own
//!   framing (`Content-Length` or chunked,
//!   each chunk's data ended by CRLF or a bare LF; malformed, the dev
//!   server's connection is cut and the client gets 400, unless the answer
//!   began),
//!   and nothing after it: what follows is the client's next request, read
//!   and checked as any. The answer comes back as the dev server gives it,
//!   its connection's own headers left out and its body by its framing (by
//!   length, chunked, or until the dev server closes), but for two headers
//!   ([`AnswerHead::for_preview`]): `Cache-Control: no-store` in place of its
//!   own caching ones, since every preview has the same URLs and the browser
//!   would show one's files in another; and a `Location` on the dev server
//!   itself (`http[s]://localhost:<port>/…`) as its path on the gateway. The
//!   client's connection then waits for its next request (up to [`KEEP_IDLE`]) when
//!   the request let it (HTTP/1.1, no `Connection: close`), the answer is
//!   HTTP/1.1, its end is known (by length, chunked, or no body) and the
//!   request's body was all sent when it began; else the answer says
//!   `Connection: close` and both connections close. Only an upgrade the dev
//!   server accepts (101) splices the two connections, bytes both ways until
//!   either side closes; an upgrade refused closes too.
//! - A page the browser loads ([`loads_page`]: `Sec-Fetch-Dest` `document`,
//!   `iframe` or `frame`, or a GET without it that accepts `text/html`) is
//!   asked for with `Accept-Encoding: identity`. When its answer is 2xx
//!   `text/html` in plain bytes, in an encoding that reads ASCII as such,
//!   its body is held, up to [`PAGE_LIMIT`] bytes, and passed on with
//!   [`PICKER_TAG`] right after its `<head>` (else before its `</head>`, else
//!   at its start, past a doctype), by `Content-Length` (no longer chunked,
//!   its trailers dropped). A longer one, one not whole within [`PAGE_WAIT`]
//!   (a page rendered as it streams: what came is passed on then, the rest
//!   as it comes), one that sets a Content Security Policy by a `<meta>`,
//!   which would not bind a script before it, or may (one in or after a
//!   `<template>`, say: [`unsure_after`]), and any other answer pass as
//!   they came, without the picker. Its own headers stay, a Content Security
//!   Policy too: a page whose policy keeps the picker from
//!   running is one the phone can't comment on.
//!
//! The desktop app's device hub (`expo-device-hub`), on the port its record
//! names ([`previews::hub_port`]), is only watched and touched through here,
//! one running simulator or emulator at a time. Another machine's server
//! says whether a port is its hub as it opens each stream
//! ([`crate::hub::Upstream::device_hub`]), before anything is written to it;
//! refused, the stream is closed. When a machine has a record that can't be
//! read, any of its ports may be the hub's: 502 for them all. It opens only with
//! [`DEVICE_PARAM`]`=<id>` in `/__gentle/open`'s `path`, which the preview's
//! signed cookie then names too: 403 without one, 400 when it isn't an id
//! ([`device_id`]), and 403 for a device on any other port, that of a hub
//! gone since included. Of it goes on only what [`hub_ask`] lists, whoever
//! asks; the rest gets 403 before anything is forwarded:
//!
//! - its page and what that is made of. The page gets, in the picker's
//!   place, the hub's own pin to that device ([`pin_tag`], as the desktop's
//!   device tabs pin it), so it never picks one itself (it would start the
//!   first running device's stream). It is held whole however long it
//!   takes, and an answer the pin can't go in (not a page as above, or
//!   longer than [`PAGE_LIMIT`]) gets 502 with nothing of it passed on;
//! - the device's state and its video, MJPEG or H.264 over HTTP or, for an
//!   emulator, on its WebSocket. An iOS simulator's video starts with
//!   `POST` [`HUB_START`], which starts the simulator too when it is off: it
//!   goes on only once the hub, asked right then ([`running`]), says this
//!   one runs, written by the gateway ([`hub_start`]), whatever the
//!   browser's named; one that stops in the instant between would start
//!   again;
//! - its WebSockets: the list of devices (which the hub only sends: other
//!   devices' names show in it), and the device's own input. That one
//!   carries, all alike, touches, keys, text and the buttons (Home, app
//!   switcher, lock; back on Android; on iOS rotation, folding and pasting a
//!   text too); what is in it isn't read here, but the hub takes nothing on
//!   it that manages a device.
//!
//! Left out with that: starting, stopping, creating and erasing devices,
//! installing apps, permissions, location, logs, screenshots, copying from
//! the clipboard, stream settings, an emulator's rotation, and the
//! simulators' command channel
//! (`exec-ws`), one WebSocket for actions on the device, its files and the
//! hub itself, which can't be told apart without reading it. A hub started
//! with `--transport webrtc` shows nothing here: WebRTC carries video over
//! UDP straight to the machine's addresses.
//!
//! Who gets in: whom phone access lets in (`web::admit`): only connections
//! from this machine, naming it or its own MagicDNS name, with
//! `Tailscale-User-Login` this machine's owner in Tailscale, or without it
//! only with `--web-local`. Those headers any process of this machine can
//! send, so what keeps another account out is the key, as phone access's
//! prefix does there: kept owner-only beside it, handed only to whom phone
//! access lets in. There is no secret path: the cookies are `HttpOnly` and
//! `SameSite=Lax`, so a page of another site can't make the phone's browser
//! send them along with a subrequest, which then gets 404; nor can a
//! previewed page's scripts read the key to open another preview with
//! `/__gentle/open` (the URL that carries it is only the frame's first
//! request, answered with a redirect), nor name another preview with a
//! [`COOKIE`] of their own for a path of theirs, which the browser would
//! send first: they can't sign it. A request
//! that names an `Origin` other than the gateway's own as the browser sees
//! it (the scheme `X-Forwarded-Proto` says, else `http`, and its `Host`)
//! gets 403, a WebSocket's too. Never previewed (403): port 0 of any
//! machine, and this machine's phone access's port and the gateway's own,
//! so it never forwards to itself or around phone access's prefix; another
//! machine's server refuses its own, also 403 ([`refusal_there`]). What
//! another machine's server says of itself the phone reads said of that
//! machine. A proxy's request (another host's
//! URL, `CONNECT`, `*`) and a header value that isn't UTF-8 get 400. A
//! machine is named by its id in the host's list ([`machine_id`]: printable
//! ASCII without spaces, 400 otherwise), kept in [`COOKIE`] percent-encoded
//! so the cookie never carries a separator or a line break; one the hub
//! doesn't follow gets 404, one whose server is too old to open its ports
//! 501, both before anything is forwarded.
//!
//! Limits: [`CONNECTIONS`] at once, apart from phone access's: one more
//! gets 503 with `Retry-After: 1` and is closed (past [`REFUSING`] such
//! answers under way, closed at once), and the server's log says so once
//! for each burst, which ends only once a connection is taken with at most
//! [`REARM`] open; a request's head within phone access's read deadline (a
//! later one on a kept connection begins within [`KEEP_IDLE`]), with as
//! many headers and bytes (431 past them), and a target whose
//! escapes decode as UTF-8 (400 otherwise); a body whose length can't be
//! told (both framings, another coding, differing lengths) gets 400, and an
//! upgrade carries none; the dev server reached within [`CONNECT_DEADLINE`]
//! on `127.0.0.1` or `::1` (another machine's as its server reaches it,
//! the stream opened within the hub's answer deadline; unreached, refused
//! there or nothing answering, 502 with why), answering HTTP/1.x with a
//! head of at most [`ANSWER_HEAD_LIMIT`] bytes and [`ANSWER_HEADERS`]
//! headers (502 otherwise). Each write to the dev server ends within phone
//! access's write deadline (another machine's stream is cut past it, by the
//! gateway's own clock, [`Timed`]). A request's body may take as long as it
//! needs while it keeps coming; with nothing of it for [`BODY_IDLE`] while
//! the gateway waits for more (not for the dev server to take what came),
//! the dev server's connection is cut and the client gets 408, or only its
//! connection closed when the answer began. Once its request is all sent,
//! body included, the dev server begins its answer (its final head, whatever
//! interim ones came before, or 101)
//! within [`ANSWER_DEADLINE`], else its connection is cut and the client
//! gets 504. Until the answer is all passed on, the client is watched
//! ([`Watch`]): one that leaves cuts the dev server's connection too and
//! gets no more of it, so a request nobody waits for, or a stream nobody
//! reads any more, holds no connection of the gateway's. Leaving is
//! closing its connection or saying it sends no more, which TCP doesn't
//! tell apart (`tailscale serve` closes a request the phone gave up on):
//! a client must not half-close its side (as `nc -N` does) before it has
//! its whole answer, or it loses the rest. One that sent more behind its
//! request is only seen to leave by the next write to it. Once the answer
//! begins there is no deadline for it: its body or a WebSocket lasts as
//! long as both sides keep it, however quiet, and stopping the gateway cuts every
//! one, kept connections waiting for a request too. Only a spliced client
//! that stops sending, or is gone, which looks the same, tells this machine's
//! dev server so, which may still answer for [`SPLICE_LEFT`]; then it is cut.
//! Another machine's stream has no half to close and is cut whole at once.
//! Closing, what the client still sends is read and dropped for up to
//! [`LINGER`], so the answer isn't lost to a reset.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use ring::hmac;
use serde_json::json;

use pi_rpc::remote::relay as wire;

use crate::hub::{Failure, Hub, THIS};
use crate::previews;
use crate::web::{self, Request, Slot};

/// The port the gateway listens on unless told another.
pub const DEFAULT_PORT: u16 = 47473;

/// The cookie that names the preview: `<machine>:<port>:<signature>`, the
/// machine id percent-encoded and the signature the gateway's key's
/// ([`Target::cookie`]).
const COOKIE: &str = "__gentle_target";

/// The cookie that carries the gateway's key ([`Gate::key`]), which every
/// proxied request needs.
const KEY_COOKIE: &str = "__gentle_key";

/// Where the gateway's own paths are, never the preview's.
const RESERVED: &str = "/__gentle/";

/// The most connections served at once, spliced ones included.
const CONNECTIONS: usize = 128;

/// The most connections past [`CONNECTIONS`] being told so (503) at once;
/// more are closed at once.
const REFUSING: usize = 16;

/// The connections open at or below which a connection taken ends a burst
/// past [`CONNECTIONS`], so the next one is logged again: clearly below
/// the cap, not one taken in a place another just left.
const REARM: usize = CONNECTIONS - REFUSING;

/// How long a connection kept open after an answer waits for its next
/// request to begin; then it closes.
const KEEP_IDLE: Duration = Duration::from_secs(5);

/// How long, once its answer is passed on, a request's body may take to be
/// all sent for the connection to carry another request; else it closes.
const BODY_SETTLE: Duration = Duration::from_secs(1);

/// How long a page's answer may take to come whole to get the picker:
/// past it, what came is passed on as it came and the rest as it comes (a
/// page rendered as it streams shows while it does).
const PAGE_WAIT: Duration = Duration::from_secs(2);

/// The most parts of a page read ahead of the one passing them on.
const PAGE_PARTS: usize = 8;

/// How long the dev server may take to take a connection.
const CONNECT_DEADLINE: Duration = Duration::from_secs(5);

/// How long the dev server may take to begin its answer (its final head, or
/// 101), once its request is all sent.
const ANSWER_DEADLINE: Duration = Duration::from_secs(5 * 60);

/// How long a request's body may go without a byte of it arriving, while
/// the gateway waits for one.
const BODY_IDLE: Duration = Duration::from_secs(60);

/// `usual`; a debug build (the tests') takes another, in milliseconds, from
/// `GENTLE_SHELL_SERVER_TEST_GATEWAY_<name>_MS`.
fn limit(name: &str, usual: Duration) -> Duration {
    if cfg!(debug_assertions)
        && let Some(millis) = std::env::var(format!("GENTLE_SHELL_SERVER_TEST_GATEWAY_{name}_MS"))
            .ok()
            .and_then(|millis| millis.parse::<u64>().ok())
            .filter(|millis| *millis > 0)
    {
        return Duration::from_millis(millis);
    }
    usual
}

/// `span` as an error says it: in minutes when whole ones, else seconds,
/// else milliseconds.
fn said_span(span: Duration) -> String {
    let plural =
        |count: u128, unit: &str| format!("{count} {unit}{}", if count == 1 { "" } else { "s" });
    let millis = span.as_millis();
    if millis > 0 && millis.is_multiple_of(60_000) {
        plural(millis / 60_000, "minute")
    } else if millis.is_multiple_of(1000) {
        plural(millis / 1000, "second")
    } else {
        plural(millis, "millisecond")
    }
}

/// How long a dev server has to finish with a spliced connection (a
/// WebSocket) whose client is gone, or sends no more: then it is cut, so one
/// that never closes doesn't hold its place.
const SPLICE_LEFT: Duration = Duration::from_secs(5);

/// How often a client whose answer isn't all passed on is looked at.
const WATCH_TICK: Duration = Duration::from_secs(1);

/// The longest answer head the dev server may send, and its most headers.
const ANSWER_HEAD_LIMIT: usize = 64 * 1024;
const ANSWER_HEADERS: usize = 128;

/// The longest line of a chunked body: a chunk's size, a trailer.
const LINE_LIMIT: usize = 8 * 1024;

/// How long, once answered, what the client still sends is read and dropped.
const LINGER: Duration = Duration::from_secs(2);

/// The headers about one connection only, never passed on as they came.
/// Nor are those a `Connection` names ([`named_by_connection`]).
const HOP_BY_HOP: [&str; 3] = ["connection", "keep-alive", "proxy-connection"];

/// The headers that say how long an answer may be reused, never passed on
/// ([`AnswerHead::for_preview`]).
const CACHING: [&str; 3] = ["cache-control", "expires", "pragma"];

/// The element picker, served at `/__gentle/picker.js`.
const PICKER: &[u8] = include_bytes!("../web/picker.js");

/// What a page gets to load [`PICKER`].
const PICKER_TAG: &[u8] = b"<script src=\"/__gentle/picker.js\" defer></script>";

/// The longest page body held to add [`PICKER_TAG`] to; a longer one passes
/// as it came. `tests/gateway.rs` keeps a copy: change both together.
const PAGE_LIMIT: usize = 8 * 1024 * 1024;

/// The longest machine id a preview names.
const MACHINE_ID_LIMIT: usize = 512;

/// The query parameter that pins a device hub's page to one device.
const DEVICE_PARAM: &str = "__gentle_device";

/// The longest device id a page is pinned to.
const DEVICE_ID_LIMIT: usize = 128;

/// Close a preview's connection, from any thread.
type Cut = Arc<dyn Fn() + Send + Sync>;

/// The gateway listening.
pub struct Running {
    pub port: u16,
    /// Phone access's port, which it never forwards to.
    pub phone: u16,
    /// The key it lets in with, which `api/previews` hands to the phone.
    pub(crate) key: String,
    stop: Arc<AtomicBool>,
    threads: Vec<std::thread::JoinHandle<()>>,
    spliced: Arc<Spliced>,
}

impl Running {
    /// Stop listening and cut every spliced connection: once this returns,
    /// nothing listens on its port.
    pub fn stop(self) {
        self.stop.store(true, Ordering::SeqCst);
        for thread in self.threads {
            let _ = thread.join();
        }
        self.spliced.cut();
    }
}

/// The gateway bound to its port, not serving yet.
pub struct Bound {
    port: u16,
    key: String,
    listeners: Vec<TcpListener>,
}

/// Take loopback `port` for the gateway, on `127.0.0.1` and, when the
/// machine has it, `::1`, failing when another program holds either. It lets
/// in with the key kept in `<state>/gateway-key`: 64 hex digits, owner-only,
/// made on first use and again once that file is deleted.
pub fn bind(port: u16, state: &Path) -> Result<Bound> {
    let key = web::secret(&state.join("gateway-key"), "the preview gateway's key")?;
    let mut listeners = vec![
        TcpListener::bind((Ipv4Addr::LOCALHOST, port))
            .with_context(|| format!("could not listen on 127.0.0.1 port {port}"))?,
    ];
    match TcpListener::bind((Ipv6Addr::LOCALHOST, port)) {
        Ok(listener) => listeners.push(listener),
        // Another program's: a route to `[::1]` would hand it the key.
        // Windows denies a port held for its program alone.
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::AddrInUse | std::io::ErrorKind::PermissionDenied
            ) =>
        {
            return Err(error).with_context(|| format!("could not listen on ::1 port {port}"));
        }
        Err(error) => eprintln!("preview gateway: not on [::1]:{port}: {error}"),
    }
    for listener in &listeners {
        // Polled, so a stop needs no caller to wake it.
        listener.set_nonblocking(true)?;
    }
    Ok(Bound {
        port,
        key,
        listeners,
    })
}

impl Bound {
    /// Serve previews of this machine and of `hub`'s beside phone access on
    /// `phone`; `local`: without `Tailscale-User-Login` too
    /// (`--web-local`). Failing, nothing it started is left listening.
    pub fn serve(self, phone: u16, local: bool, hub: Arc<Hub>) -> Result<Running> {
        let gate = Arc::new(Gate {
            port: self.port,
            phone,
            local,
            key: self.key.clone(),
            machine: web::Seen::default(),
            hub,
            answer_deadline: limit("ANSWER", ANSWER_DEADLINE),
            body_idle: limit("BODY", BODY_IDLE),
            device_hub: previews::hub_port,
        });
        let open = Arc::new(AtomicUsize::new(0));
        let busy = Arc::new(Busy::default());
        let mut running = Running {
            port: self.port,
            phone,
            key: self.key,
            stop: Arc::new(AtomicBool::new(false)),
            threads: Vec::new(),
            spliced: Arc::default(),
        };
        for listener in self.listeners {
            let (gate, stop, open, busy, spliced) = (
                gate.clone(),
                running.stop.clone(),
                open.clone(),
                busy.clone(),
                running.spliced.clone(),
            );
            let spawned = std::thread::Builder::new()
                .name("gateway".into())
                .spawn(move || accept(&listener, &gate, &stop, &open, &busy, &spliced));
            match spawned {
                Ok(thread) => running.threads.push(thread),
                Err(error) => {
                    running.stop();
                    return Err(error).context("could not serve the preview gateway");
                }
            }
        }
        eprintln!(
            "preview gateway: listening on 127.0.0.1 port {}",
            running.port
        );
        Ok(running)
    }
}

/// Who gets in, and which ports are never previewed.
struct Gate {
    port: u16,
    phone: u16,
    /// `--web-local`.
    local: bool,
    /// The secret it lets in with: 64 hex digits, owner-only in
    /// `<state>/gateway-key`.
    key: String,
    machine: web::Seen,
    /// The machines previews are on.
    hub: Arc<Hub>,
    /// How long a dev server may take to begin its answer once its request
    /// is all sent: [`ANSWER_DEADLINE`].
    answer_deadline: Duration,
    /// How long a request's body may stop coming: [`BODY_IDLE`].
    body_idle: Duration,
    /// The port of this machine's desktop app's device hub, or why it can't
    /// be told ([`previews::hub_port`]). Another machine's server says its
    /// own as it opens a stream ([`crate::hub::Upstream::device_hub`]).
    device_hub: fn() -> Result<Option<u16>, String>,
}

impl Gate {
    /// Whether `given` is its key, compared in constant time.
    fn is_key(&self, given: &str) -> bool {
        web::same_secret(given, &self.key)
    }

    /// Whether `request` carries its key in [`KEY_COOKIE`].
    fn keyed(&self, request: &Request) -> bool {
        cookies(request, KEY_COOKIE).any(|given| self.is_key(given))
    }

    /// Whether `target` may be previewed; the status and why not.
    fn previewable(&self, target: &Target) -> Result<(), (u16, String)> {
        let own = target.machine == THIS && [self.phone, self.port].contains(&target.port);
        if target.port == 0 || own {
            return Err((403, format!("port {} is not a preview", target.port)));
        }
        self.hub.opens_ports(&target.machine).map_err(refusal)
    }

    /// Whether `target`'s port on this machine is its device hub's.
    fn hub_here(&self, target: &Target) -> Result<bool, String> {
        (self.device_hub)().map(|port| port == Some(target.port))
    }

    /// A connection to `target`'s port: on this machine's loopback, or a
    /// stream to another machine's through its server; nothing sent on it
    /// yet. Refused, and closed, when that port is its machine's device hub
    /// and no device is pinned, or the other way round ([`pinned`]).
    fn reach(&self, target: &Target) -> Result<Preview, (u16, String)> {
        if target.machine != THIS {
            let upstream = self
                .hub
                .open_stream(&target.machine, target.port)
                .map_err(refusal_there)?;
            let cut = upstream.cut.clone();
            let hub = upstream.device_hub.ok_or_else(|| {
                let port = target.port;
                format!("that machine can't tell whether port {port} is its device hub")
            });
            if let Err(refused) = pinned(target, hub) {
                cut();
                return Err(refused);
            }
            let writer = Timed::new(upstream.writer, cut.clone(), web::WRITE_DEADLINE)
                .map_err(|error| (502, format!("could not reach the preview: {error}")))?;
            return Ok(Preview {
                reader: upstream.reader,
                writer: Box::new(writer),
                said_all: cut.clone(),
                cut,
            });
        }
        pinned(target, self.hub_here(target))?;
        let socket = connect(target.port).ok_or_else(|| {
            let why = format!("nothing answers on port {} of this machine", target.port);
            (502, why)
        })?;
        let _ = socket.set_write_timeout(Some(web::WRITE_DEADLINE));
        let cloned = || {
            socket
                .try_clone()
                .map_err(|error| (502, format!("could not use the connection: {error}")))
        };
        let (reader, cutter, closer) = (cloned()?, cloned()?, cloned()?);
        Ok(Preview {
            reader: Box::new(reader),
            writer: Box::new(socket),
            cut: Arc::new(move || {
                let _ = cutter.shutdown(Shutdown::Both);
            }),
            said_all: Arc::new(move || {
                let _ = closer.shutdown(Shutdown::Write);
            }),
        })
    }
}

/// Whether `target` is its machine's device hub opened on a device, or
/// anything else opened on none, as that machine says of its port (`hub`);
/// the status and why not. Whoever asks: the hub is never opened but on one
/// device, nor a port that may be it.
fn pinned(target: &Target, hub: Result<bool, String>) -> Result<(), (u16, String)> {
    match (&target.device, hub) {
        (_, Err(why)) => Err((502, why)),
        (Some(_), Ok(true)) | (None, Ok(false)) => Ok(()),
        (None, Ok(true)) => Err((403, "the device hub opens only on a running device".into())),
        (Some(_), Ok(false)) => Err((
            403,
            format!("the device hub isn't on port {} any more", target.port),
        )),
    }
}

/// What `request`, whose body is `body`, asks of `target`, and what its
/// answer goes out with; the status and why not. Only the device hub's are
/// limited ([`hub_ask`]).
fn asks<'a>(
    target: &'a Target,
    request: &Request,
    body: Body,
) -> Result<(Option<HubAsk>, Dress<'a>), (u16, String)> {
    let Some(id) = &target.device else {
        return Ok((None, Dress::Picker));
    };
    match hub_ask(request, id) {
        Some(HubAsk::Page) if body == Body::Empty => Ok((Some(HubAsk::Page), Dress::Pinned(id))),
        Some(HubAsk::Start) => Ok((Some(HubAsk::Start), Dress::Bare)),
        Some(ask) if body == Body::Empty => Ok((Some(ask), Dress::Bare)),
        _ => Err((
            403,
            format!("the device hub only shows, and passes touches to, {id} here"),
        )),
    }
}

/// Whether device `id` runs, as the device hub `target` is says when asked
/// now, on a connection of the gateway's own ([`Gate::reach`]), closed
/// however this ends: 403 when it doesn't, 502 when that can't be told
/// within [`previews::DEVICES_DEADLINE`]. `client` and that connection are
/// cut when the gateway stops.
fn running(
    gate: &Gate,
    target: &Target,
    id: &str,
    client: &TcpStream,
    stop: &AtomicBool,
    spliced: &Spliced,
) -> Result<(), (u16, String)> {
    let mut hub = gate.reach(target)?;
    let _cutting = Cutting(hub.cut.clone());
    let stopping = || (502, "the preview gateway is stopping".to_string());
    let _kept = spliced
        .add(stop, client, hub.cut.clone())
        .ok_or_else(stopping)?;
    let late = Arc::new(AtomicBool::new(false));
    let (done, ended) = mpsc::channel::<()>();
    let (cut, cut_late) = (hub.cut.clone(), late.clone());
    std::thread::Builder::new()
        .name("gateway-devices".into())
        .spawn(move || {
            let over = ended.recv_timeout(previews::DEVICES_DEADLINE);
            if over == Err(mpsc::RecvTimeoutError::Timeout) {
                cut_late.store(true, Ordering::SeqCst);
                cut();
            }
        })
        .map_err(|error| (502, format!("could not ask the device hub: {error}")))?;
    let said = previews::ask_devices(target.port, &mut hub.reader, &mut hub.writer);
    drop(done);
    if late.load(Ordering::SeqCst) {
        return Err((502, previews::DEVICES_LATE.into()));
    }
    match said.and_then(|running| running.runs(id)) {
        Ok(true) => Ok(()),
        Ok(false) => Err((403, format!("the device hub doesn't start {id} here"))),
        Err(why) => Err((502, why)),
    }
}

/// What the hub's failure to reach a preview answers.
fn refusal(failure: Failure) -> (u16, String) {
    match failure {
        Failure::Unknown(why) => (404, why),
        Failure::Unsupported(why) => (501, why),
        Failure::Unreachable(why) | Failure::Refused(why) => (502, why),
    }
}

/// What the hub's failure to open a stream to another machine's port
/// answers: as [`refusal`], but that machine's server refusing one of its
/// own ports ([`wire::TCP_OWN_PORT`]) is 403, as this machine's own are,
/// and what that server says of itself is said of that machine.
fn refusal_there(failure: Failure) -> (u16, String) {
    match failure {
        Failure::Refused(why) if why == wire::TCP_OWN_PORT => (403, there(&why)),
        Failure::Refused(why) => (502, there(&why)),
        failure => refusal(failure),
    }
}

/// `why`, which another machine's server said of itself, said of that
/// machine.
fn there(why: &str) -> String {
    why.replace("this machine", "that machine")
        .replace("this server", "that machine's server")
}

/// Whether `id` may name a machine: printable ASCII, no spaces, at most
/// [`MACHINE_ID_LIMIT`] bytes.
fn machine_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= MACHINE_ID_LIMIT && id.bytes().all(|byte| byte.is_ascii_graphic())
}

/// Whether `id` may name a device to pin a hub's page to: a simulator's
/// UDID or an emulator's adb serial (`emulator-5554`, `host:port`), at most
/// [`DEVICE_ID_LIMIT`] letters, digits, `.`, `_`, `:` or `-`. Nothing that
/// could end the script it goes in.
pub(crate) fn device_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= DEVICE_ID_LIMIT
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._:-".contains(&byte))
}

/// The script that pins the device hub's page to device `id`, as the
/// desktop app's device tabs do; `id` is a [`device_id`].
fn pin_tag(id: &str) -> Vec<u8> {
    format!("<script>window.__EXPO_DEVICE_HUB_SINGLE_DEVICE__=\"{id}\";</script>").into_bytes()
}

/// What a request may ask of the device hub ([`hub_ask`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HubAsk {
    /// Its page, which gets its device's pin.
    Page,
    /// Something its page is made of or reads, or a video.
    Read,
    /// One of its WebSockets: the list of devices, or the device's touches,
    /// keys and (Android) video.
    Socket,
    /// Start showing an iOS simulator, which would start the simulator too
    /// if it weren't running.
    Start,
}

/// Where the device hub (`expo-device-hub`) serves what it shows iOS
/// simulators with, Android emulators with, and starts showing the first.
const HUB_IOS: &str = "/vendor/serve-sim/";
const HUB_ANDROID: &str = "/vendor/serve-emu/";
const HUB_START: &str = "/vendor/serve-sim/grid/api/start";

/// What `request` asks of the device hub opened on `device`; none for
/// anything but watching and touching that one device, which is refused:
/// the rest of the hub starts, stops, creates and erases devices, installs
/// apps, reads and writes files, and shows other devices. Only what its page
/// needs is here, by exact path; one written in a way the hub may read
/// otherwise (an escape, `//`, `..`), or that names a device twice or
/// another one, is none of it.
fn hub_ask(request: &Request, device: &str) -> Option<HubAsk> {
    let (path, query) = request
        .target
        .split_once('?')
        .unwrap_or((&request.target, ""));
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || b"/._-".contains(&byte);
    let folded = path.contains("//") || path.split('/').any(|part| part == "." || part == "..");
    if !path.bytes().all(plain) || folded || query.contains('#') {
        return None;
    }
    // Which device it names, here and to the gateway.
    let mut named = 0;
    for pair in query.split('&') {
        let (name, id) = pair.split_once('=').unwrap_or((pair, ""));
        let name = web::decode(name)?;
        if ["device", DEVICE_PARAM].contains(&name.as_str()) {
            if !web::decode(id)?.eq_ignore_ascii_case(device) {
                return None;
            }
            named += usize::from(name == "device");
        }
    }
    let named = match named {
        0 => false,
        1 => true,
        _ => return None,
    };
    let ios = path.strip_prefix(HUB_IOS);
    let android = path.strip_prefix(HUB_ANDROID);
    if upgrades(request) {
        let socket = request.method == "GET"
            && request
                .header("upgrade")
                .is_some_and(|to| to.trim().eq_ignore_ascii_case("websocket"))
            && (path == "/api/devices/ws"
                || (named && (ios == Some("helper/ws") || android == Some("ws"))));
        return socket.then_some(HubAsk::Socket);
    }
    if request.header("upgrade").is_some() {
        return None;
    }
    if request.method == "POST" {
        return (path == HUB_START && query.is_empty()).then_some(HubAsk::Start);
    }
    if request.method != "GET" {
        return None;
    }
    if path == "/" || path == "/index.html" {
        return Some(HubAsk::Page);
    }
    let asset = path == "/favicon.ico"
        || path.starts_with("/_expo/static/")
        || path.starts_with("/assets/");
    let state = named && (ios == Some("api") || android == Some("api"));
    // `helper/<device>/<video>`; a folding one has a video a screen.
    let video = ios
        .and_then(|rest| rest.strip_prefix("helper/")?.split_once('/'))
        .is_some_and(|(id, video)| {
            let video = video
                .strip_prefix("panel/1/")
                .or_else(|| video.strip_prefix("panel/3/"))
                .unwrap_or(video);
            id.eq_ignore_ascii_case(device) && ["stream.mjpeg", "stream.avcc"].contains(&video)
        });
    (asset || state || video).then_some(HubAsk::Read)
}

/// The request that has the device hub on `port` start showing iOS simulator
/// `id`: the gateway's own, whatever the browser's said.
fn hub_start(port: u16, id: &str) -> String {
    let body = json!({ "udid": id }).to_string();
    format!(
        "POST {HUB_START} HTTP/1.1\r\nHost: localhost:{port}\r\n\
         Origin: http://localhost:{port}\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

/// What an answer goes out with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Dress<'a> {
    /// A page the browser loads ([`loads_page`]), with the picker.
    Picker,
    /// The device hub's page, with its pin to this device, or not at all.
    Pinned(&'a str),
    /// As it came: the rest of the device hub's.
    Bare,
}

/// Cuts its preview's connection once dropped.
struct Cutting(Cut);

impl Drop for Cutting {
    fn drop(&mut self) {
        (self.0)();
    }
}

/// The preview's end of a proxied connection.
struct Preview {
    reader: Box<dyn Read + Send>,
    writer: Box<dyn Write + Send>,
    /// Close it both ways.
    cut: Cut,
    /// Tell it the client sends no more, what it sends still coming: this
    /// machine's port; another machine's stream has no such half, and is
    /// cut.
    said_all: Cut,
}

/// A writer to another machine's stream whose every write ends within a
/// deadline, as a write deadline ends one to this machine's port: one that
/// takes longer cuts the stream. Its own thread keeps the time until it is
/// dropped.
struct Timed {
    writer: Box<dyn Write + Send>,
    clock: Arc<Clock>,
}

/// When the write under way began, if one is, and whether its writer is
/// gone.
#[derive(Default)]
struct Clock {
    state: Mutex<(Option<Instant>, bool)>,
    changed: Condvar,
}

impl Clock {
    /// Call `cut` once a write has taken longer than `deadline`; return when
    /// the writer is gone.
    fn keep(&self, deadline: Duration, cut: &dyn Fn()) {
        let mut state = self.state.lock().unwrap();
        loop {
            state = match *state {
                (_, true) => return,
                (None, false) => self.changed.wait(state).unwrap(),
                (Some(began), false) => {
                    let left = (began + deadline).saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        drop(state);
                        cut();
                        return;
                    }
                    self.changed.wait_timeout(state, left).unwrap().0
                }
            };
        }
    }

    fn set(&self, began: Option<Instant>, gone: bool) {
        *self.state.lock().unwrap() = (began, gone);
        self.changed.notify_all();
    }
}

impl Timed {
    fn new(writer: Box<dyn Write + Send>, cut: Cut, deadline: Duration) -> std::io::Result<Self> {
        let clock = Arc::new(Clock::default());
        let kept = clock.clone();
        std::thread::Builder::new()
            .name("gateway-clock".into())
            .spawn(move || kept.keep(deadline, &*cut))?;
        Ok(Self { writer, clock })
    }
}

impl Write for Timed {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.clock.set(Some(Instant::now()), false);
        let written = self.writer.write(bytes);
        self.clock.set(None, false);
        written
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.writer.flush()
    }
}

impl Drop for Timed {
    fn drop(&mut self) {
        self.clock.set(None, true);
    }
}

/// A preview: a port on a machine, and, when that is its device hub, the one
/// device it is opened on.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Target {
    machine: String,
    port: u16,
    device: Option<String>,
}

impl Target {
    /// Where it is, as its errors say.
    fn place(&self) -> &str {
        if self.machine == THIS {
            "this machine"
        } else {
            &self.machine
        }
    }

    /// Its [`COOKIE`] value: [`Self::named`], then `:` and its signature
    /// with the gateway's `key` ([`signer`]), in lowercase hex.
    fn cookie(&self, key: &str) -> String {
        let named = self.named();
        let signature = hmac::sign(&signer(key), named.as_bytes());
        let hex: String = signature
            .as_ref()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        format!("{named}:{hex}")
    }

    /// What its [`COOKIE`] value names and signs: `<machine>:<port>`, the
    /// machine id percent-encoded, then `~<device>` (neither a [`device_id`]
    /// nor an encoded machine has a `~`).
    fn named(&self) -> String {
        let mut machine = String::new();
        for byte in self.machine.bytes() {
            if byte.is_ascii_alphanumeric() || b"-._".contains(&byte) {
                machine.push(byte as char);
            } else {
                machine.push_str(&format!("%{byte:02X}"));
            }
        }
        let device = self.device.as_ref().map(|id| format!("~{id}"));
        let device = device.unwrap_or_default();
        format!("{machine}:{}{device}", self.port)
    }

    /// The preview `request`'s [`COOKIE`] names: the first of its values
    /// signed with the gateway's `key` and well formed, in the order sent.
    /// One it didn't sign (a previewed page's script can set one for a path
    /// of its own, which the browser sends first) is passed over.
    fn of(request: &Request, key: &str) -> Option<Self> {
        let signer = signer(key);
        cookies(request, COOKIE).find_map(|value| Self::signed(value, &signer))
    }

    /// The preview a [`COOKIE`] `value` names, when `signer` signed it and
    /// it is only as [`Self::cookie`] writes it.
    fn signed(value: &str, signer: &hmac::Key) -> Option<Self> {
        let (named, signature) = value.rsplit_once(':')?;
        let (on, device) = match named.split_once('~') {
            Some((on, id)) if device_id(id) => (on, Some(id.to_string())),
            Some(_) => return None,
            None => (named, None),
        };
        let (machine, port) = on.rsplit_once(':')?;
        if !machine
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-._%".contains(&byte))
        {
            return None;
        }
        let signature = signature_bytes(signature)?;
        // In constant time.
        hmac::verify(signer, named.as_bytes(), &signature).ok()?;
        let machine = web::decode(machine).filter(|machine| machine_id(machine))?;
        Some(Self {
            machine,
            port: port.parse().ok()?,
            device,
        })
    }
}

/// What signs a [`COOKIE`] value: HMAC-SHA256 keyed by the gateway's `key`
/// (its 64 hex digits, as text).
fn signer(key: &str) -> hmac::Key {
    hmac::Key::new(hmac::HMAC_SHA256, key.as_bytes())
}

/// The bytes of a [`COOKIE`] value's signature as [`Target::cookie`] writes
/// it: 32 bytes in 64 lowercase hex digits; none otherwise.
fn signature_bytes(hex: &str) -> Option<Vec<u8>> {
    let lower = |byte: &u8| byte.is_ascii_digit() || (b'a'..=b'f').contains(byte);
    if hex.len() != 64 || !hex.as_bytes().iter().all(lower) {
        return None;
    }
    hex.as_bytes()
        .chunks(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok())
        .collect()
}

/// The values of `request`'s cookies called `name`, as sent.
fn cookies<'a>(request: &'a Request, name: &'a str) -> impl Iterator<Item = &'a str> + 'a {
    request
        .headers
        .iter()
        .filter(|(header, _)| header.eq_ignore_ascii_case("cookie"))
        .flat_map(|(_, value)| value.split(';'))
        .filter_map(move |pair| {
            let (given, value) = pair.trim().split_once('=')?;
            (given.trim() == name).then_some(value.trim())
        })
}

/// The connections open, waiting for a request or proxied, so a stop cuts
/// them.
#[derive(Default)]
struct Spliced {
    next: AtomicU64,
    /// Each one's client and how to cut its preview's end, by a number of
    /// its own.
    open: Mutex<HashMap<u64, (TcpStream, Cut)>>,
}

impl Spliced {
    /// Keep `client` and its preview's `cut` until the guard returned is
    /// dropped; none once stopped, or when they can't be kept.
    fn add<'a>(&'a self, stop: &AtomicBool, client: &TcpStream, cut: Cut) -> Option<Kept<'a>> {
        let client = client.try_clone().ok()?;
        let mut open = self.open.lock().unwrap();
        // Under the lock: a stop either sees it or is seen here.
        if stop.load(Ordering::SeqCst) {
            return None;
        }
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        open.insert(id, (client, cut));
        Some(Kept(self, id))
    }

    /// Close every connection kept.
    fn cut(&self) {
        let open: Vec<_> = self.open.lock().unwrap().drain().collect();
        for (_, (client, cut)) in open {
            let _ = client.shutdown(Shutdown::Both);
            cut();
        }
    }
}

/// A spliced connection kept in [`Spliced`], until dropped.
struct Kept<'a>(&'a Spliced, u64);

impl Drop for Kept<'_> {
    fn drop(&mut self) {
        self.0.open.lock().unwrap().remove(&self.1);
    }
}

/// A client whose request is under way, watched on a thread of its own
/// ([`watch`]): the dev server taking past the deadline to begin its answer
/// cuts the preview's end, and so does the client leaving, until the answer
/// is all passed on.
struct Watch {
    /// The gateway's end of the client's connection.
    client: TcpStream,
    state: Mutex<Watched>,
    changed: Condvar,
}

/// How a [`Watch`] stands.
#[derive(Default)]
struct Watched {
    /// The request's body is still being sent, read from the client by
    /// that: it isn't looked at meanwhile.
    sending: bool,
    /// The answer began: no deadline for it any more.
    answered: bool,
    /// The answer is all passed on, or the request is over: no longer
    /// watched.
    over: bool,
    /// Why the preview's end was cut, if it was.
    cut: Option<Cutoff>,
}

/// Why a [`Watch`] cut the preview's end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cutoff {
    /// The client left.
    Left,
    /// The dev server didn't begin its answer in time.
    Late,
    /// The request's body is malformed: the dev server would wait for the
    /// rest of it.
    Malformed,
    /// The request's body stopped coming ([`BODY_IDLE`]).
    Stalled,
}

impl Watch {
    /// `client` watched, its request's body still `sending`.
    fn new(client: TcpStream, sending: bool) -> Self {
        Self {
            client,
            state: Mutex::new(Watched {
                sending,
                ..Watched::default()
            }),
            changed: Condvar::new(),
        }
    }

    /// The request's body is sent: the client can be looked at.
    fn sent(&self) {
        self.state.lock().unwrap().sending = false;
        self.changed.notify_all();
    }

    /// The answer began: it may take as long as it needs, while the client
    /// is there.
    fn answered(&self) {
        self.state.lock().unwrap().answered = true;
    }

    /// The answer is all passed on, or the request is over: stop watching.
    /// The watch may still be about to look at the client, so its read
    /// timeout stays, for who reads the client next to set its own or bear
    /// with it ([`splice`]). Once is enough.
    fn over(&self) {
        self.state.lock().unwrap().over = true;
        self.changed.notify_all();
    }

    /// Whether the request's body is still being sent.
    fn sending(&self) -> bool {
        self.state.lock().unwrap().sending
    }

    /// Why it cut the preview's end, if it did.
    fn cutoff(&self) -> Option<Cutoff> {
        self.state.lock().unwrap().cut
    }

    /// Mark it cut for `why`, unless the request was over first, or, but for
    /// the client leaving or its body stopping, the answer began; whether so.
    fn cut_for(&self, why: Cutoff) -> bool {
        let mut state = self.state.lock().unwrap();
        if state.over || (matches!(why, Cutoff::Late | Cutoff::Malformed) && state.answered) {
            return false;
        }
        state.cut = Some(why);
        true
    }
}

/// Whether a read that failed with `error` only had nothing to read within
/// its timeout.
fn nothing_yet(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::WouldBlock
            | std::io::ErrorKind::TimedOut
            | std::io::ErrorKind::Interrupted
    )
}

/// Watch `watched`'s client until its answer is all passed on: once it
/// leaves (its connection closed, or no more to send from it: a client that
/// half-closes meanwhile is taken as gone, as a closed one can't be told
/// apart from it), or `deadline` passes from when its request is all sent
/// with no answer begun, `cut` the preview's end. Not looked at while its
/// body is being sent, which has its own limit ([`BODY_IDLE`]); then every `tick` (its
/// read timeout, set only before the request is over, never after) while
/// nothing comes from it; while what it sent waits unread, it is there.
fn watch(watched: &Watch, cut: &dyn Fn(), deadline: Duration, tick: Duration) {
    let until = {
        let mut state = watched.state.lock().unwrap();
        while state.sending && !state.over {
            state = watched.changed.wait(state).unwrap();
        }
        if state.over {
            return;
        }
        let _ = watched.client.set_read_timeout(Some(tick));
        Instant::now() + deadline
    };
    loop {
        let late = {
            let state = watched.state.lock().unwrap();
            if state.over {
                return;
            }
            !state.answered && Instant::now() >= until
        };
        if late {
            if watched.cut_for(Cutoff::Late) {
                cut();
                return;
            }
            // Answered just then, or over.
            continue;
        }
        match watched.client.peek(&mut [0u8; 1]) {
            // Closed, or no more from it: gone.
            Ok(0) => {}
            Err(error) if !nothing_yet(&error) => {}
            // What it sent, unread: there; looked at again in a while.
            Ok(_) => {
                std::thread::sleep(tick);
                continue;
            }
            // Nothing within the tick: still there.
            Err(_) => continue,
        }
        if watched.cut_for(Cutoff::Left) {
            cut();
        }
        return;
    }
}

/// How the gateway stands past its cap, [`CONNECTIONS`].
#[derive(Default)]
struct Busy {
    /// The connections past it being told so.
    refusing: Arc<AtomicUsize>,
    /// Whether this burst past it was logged: until a connection is taken
    /// with at most [`REARM`] open.
    said: AtomicBool,
}

impl Busy {
    /// Tell `client`, one connection past the cap, to come back in a
    /// second, on a thread of its own; past [`REFUSING`] of those under
    /// way, close it at once. Only the first of a burst is logged.
    fn refuse(&self, client: TcpStream) {
        if !self.said.swap(true, Ordering::SeqCst) {
            eprintln!(
                "preview gateway: busy, {CONNECTIONS} connections at once: answering 503 \
                 until one ends"
            );
        }
        let slot = Slot(self.refusing.clone());
        if self.refusing.fetch_add(1, Ordering::SeqCst) >= REFUSING
            || client.set_nonblocking(false).is_err()
        {
            return;
        }
        let _ = std::thread::Builder::new()
            .name("gateway-busy".into())
            .spawn(move || {
                let _slot = slot;
                refuse(client);
            });
    }

    /// A connection was taken, `open` now open: at most [`REARM`], a burst
    /// past the cap, if any, is over.
    fn taken(&self, open: usize) {
        if open <= REARM {
            self.said.store(false, Ordering::SeqCst);
        }
    }
}

/// Answer `client` 503, with `Retry-After: 1`, and close it.
fn refuse(mut client: TcpStream) {
    let _ = client.set_write_timeout(Some(LINGER));
    let why =
        json!({"error": "the preview gateway is busy: too many connections at once"}).to_string();
    let head = format!(
        "HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nRetry-After: 1\r\nCache-Control: no-store\r\n\
         Connection: close\r\n\r\n",
        why.len()
    );
    let answered = client
        .write_all(head.as_bytes())
        .and_then(|()| client.write_all(why.as_bytes()))
        .and_then(|()| client.flush());
    if answered.is_ok() {
        finish(&client);
    }
}

fn accept(
    listener: &TcpListener,
    gate: &Arc<Gate>,
    stop: &Arc<AtomicBool>,
    open: &Arc<AtomicUsize>,
    busy: &Busy,
    spliced: &Arc<Spliced>,
) {
    while !stop.load(Ordering::SeqCst) {
        let Ok((socket, peer)) = listener.accept() else {
            std::thread::sleep(web::ACCEPT_PAUSE);
            continue;
        };
        // Past the cap, told so.
        let slot = Slot(open.clone());
        let before = open.fetch_add(1, Ordering::SeqCst);
        if before >= CONNECTIONS {
            drop(slot);
            busy.refuse(socket);
            continue;
        }
        busy.taken(before + 1);
        if socket.set_nonblocking(false).is_err() {
            continue;
        }
        let (gate, stop, spliced) = (gate.clone(), stop.clone(), spliced.clone());
        let _ = std::thread::Builder::new()
            .name("gateway-request".into())
            .spawn(move || {
                let _slot = slot;
                serve(socket, peer, &gate, &stop, &spliced);
            });
    }
}

/// Answer with the status and why, as JSON.
fn failed(stream: &mut TcpStream, (status, why): (u16, String)) {
    let _ = web::reply(stream, status, &json!({"error": why}));
}

/// What a request leaves its connection to.
enum Next {
    /// Read the next request on it: what came of that already.
    Keep(Vec<u8>),
    /// Close it; the thread still sending a request's body, if any.
    Close(Option<JoinHandle<()>>),
}

/// Answer the requests on `client`, one after another while each lets it
/// stay open, each checked as the first was; then close it.
fn serve(
    mut client: TcpStream,
    peer: SocketAddr,
    gate: &Gate,
    stop: &AtomicBool,
    spliced: &Spliced,
) {
    let _ = client.set_write_timeout(Some(web::WRITE_DEADLINE));
    // Kept, so a stop cuts it while it waits for a request too.
    let kept = spliced.add(stop, &client, Arc::new(|| {}));
    let mut sending = None;
    if kept.is_some() {
        let mut came = Vec::new();
        let mut first = true;
        sending = loop {
            let asked = match next_request(&mut client, came, first) {
                Ok(asked) => asked,
                Err(Some(error)) => {
                    failed(&mut client, error);
                    break None;
                }
                // A later request that never began.
                Err(None) => break None,
            };
            match answer(&mut client, peer, gate, stop, spliced, asked) {
                Next::Keep(left) if !stop.load(Ordering::SeqCst) => {
                    came = left;
                    first = false;
                }
                Next::Keep(_) => break None,
                Next::Close(sending) => break sending,
            }
        };
    }
    drop(kept);
    finish(&client);
    // Wakes a request body still being read, so its thread ends.
    let _ = client.shutdown(Shutdown::Both);
    if let Some(sending) = sending {
        let _ = sending.join();
    }
}

/// A request as read from its connection.
struct Asked {
    request: Request,
    /// What came after its head.
    rest: Vec<u8>,
    /// Whether its connection may carry another request after it
    /// ([`persistent`]).
    persistent: bool,
}

/// The next request on `client`, `came` what arrived of it already. The first comes whole within phone
/// access's read deadline; a later one begins within [`KEEP_IDLE`], then
/// has as long. The status and why it can't be read; none when a later one
/// never began (the connection idle, closed or cut).
fn next_request(
    client: &mut TcpStream,
    mut came: Vec<u8>,
    first: bool,
) -> Result<Asked, Option<(u16, String)>> {
    let mut idle = !first && came.is_empty();
    let mut deadline = Instant::now() + if idle { KEEP_IDLE } else { web::READ_DEADLINE };
    let late = || (408, "the request took too long".to_string());
    let mut chunk = [0u8; 4096];
    loop {
        if !came.is_empty()
            && let Some((length, request)) = web::parse_head(&came).map_err(Some)?
        {
            let rest = came.split_off(length);
            let persistent = persistent(&came, &request);
            return Ok(Asked {
                request,
                rest,
                persistent,
            });
        }
        let Some(left) = deadline
            .checked_duration_since(Instant::now())
            .filter(|left| !left.is_zero())
        else {
            return Err((!idle).then(late));
        };
        if client.set_read_timeout(Some(left)).is_err() {
            return Err((!idle).then(late));
        }
        match client.read(&mut chunk) {
            Ok(0) => return Err((!idle).then(|| (400, "the request ended early".to_string()))),
            Ok(read) => {
                came.extend_from_slice(&chunk[..read]);
                if idle {
                    idle = false;
                    deadline = Instant::now() + web::READ_DEADLINE;
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                return Err((!idle).then(late));
            }
            Err(_) => {
                return Err((!idle).then(|| (400, "the request did not arrive".to_string())));
            }
        }
    }
}

/// Whether the request with `head` lets its connection carry another after
/// it: HTTP/1.1, and no `close` among its `Connection` options.
fn persistent(head: &[u8], request: &Request) -> bool {
    let line = head
        .split(|byte| *byte == b'\n')
        .map(<[u8]>::trim_ascii)
        .find(|line| !line.is_empty());
    let closing = connection_options(fields(request)).any(|option| option == "close");
    line.is_some_and(|line| line.ends_with(b" HTTP/1.1")) && !closing
}

/// Answer the request `asked` on `client`: the gateway's own, or the
/// preview's. Only a preview's answer whose end is known keeps the
/// connection; the gateway's own answers and its refusals close it.
fn answer(
    client: &mut TcpStream,
    peer: SocketAddr,
    gate: &Gate,
    stop: &AtomicBool,
    spliced: &Spliced,
    asked: Asked,
) -> Next {
    let Asked {
        request,
        rest,
        persistent,
    } = asked;
    let request = &request;
    let admitted = web::admit(
        peer.ip(),
        request.header("host"),
        request.header("tailscale-user-login"),
        gate.local,
        || web::this_machine(&gate.machine),
    );
    if let Err(why) = admitted {
        eprintln!(
            "preview gateway: refused {} {}: {why}",
            request.method, request.path
        );
        failed(client, (403, why));
        return Next::Close(None);
    }
    let refused = if request.method == "CONNECT" || !request.target.starts_with('/') {
        Some("only a path on this server is served".to_string())
    } else if request.lossy {
        Some("a header value must be UTF-8 text".to_string())
    } else {
        None
    };
    if let Some(why) = refused {
        failed(client, (400, why));
        return Next::Close(None);
    }
    match request.path.strip_prefix(RESERVED) {
        None => return proxy(client, request, rest, persistent, gate, stop, spliced),
        Some(_) if request.method != "GET" => {
            failed(client, (405, "that method is not served there".into()));
        }
        Some("health") => {
            let _ = web::reply(client, 200, &json!({"ok": true}));
        }
        Some("picker.js") => {
            let _ = web::send(client, 200, "text/javascript; charset=utf-8", PICKER, true);
        }
        Some("open") => match open(request, gate) {
            Ok((target, path)) => {
                let secure = scheme(request) == "https";
                let _ = see_other(client, &target, &path, &gate.key, secure);
            }
            Err(error) => failed(client, error),
        },
        Some(_) => failed(client, (404, "not found".into())),
    }
    Next::Close(None)
}

/// Close `client` without losing its answer: say no more, then read and drop
/// what it still sends for up to [`LINGER`], so the close doesn't reset the
/// connection over bytes never read.
fn finish(client: &TcpStream) {
    if client.shutdown(Shutdown::Write).is_err() {
        return;
    }
    let until = Instant::now() + LINGER;
    let mut chunk = [0u8; 4096];
    let mut reader = client;
    while let Some(left) = until
        .checked_duration_since(Instant::now())
        .filter(|left| !left.is_zero())
    {
        if reader.set_read_timeout(Some(left)).is_err() {
            return;
        }
        match reader.read(&mut chunk) {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
    }
}

/// `GET /__gentle/open`: the preview it chooses and where to go on it. Not
/// found without the gateway's key, whatever else it says.
fn open(request: &Request, gate: &Gate) -> Result<(Target, String), (u16, String)> {
    if !request.query("key").is_some_and(|key| gate.is_key(key)) {
        return Err((404, "not found".into()));
    }
    let machine = request
        .query("machine")
        .filter(|machine| !machine.is_empty())
        .ok_or((400, "machine is required".to_string()))?;
    if !machine_id(machine) {
        return Err((400, "machine must be a machine's id".into()));
    }
    let port = request
        .query("port")
        .ok_or((400, "port is required".to_string()))?
        .parse::<u16>()
        .map_err(|_| (400, "port must be a port number".to_string()))?;
    let path = request.query("path").unwrap_or("/");
    if !on_the_preview(path) {
        return Err((
            400,
            "path must be a path on the preview, starting with /".into(),
        ));
    }
    let query = web::split_target(path).map(|(_, query)| query);
    let device = query.and_then(|mut query| query.remove(DEVICE_PARAM));
    if !device.as_deref().is_none_or(device_id) {
        return Err((
            400,
            format!(
                "{DEVICE_PARAM} must name a device: up to {DEVICE_ID_LIMIT} letters, digits, \
                 '.', '_', ':' or '-'"
            ),
        ));
    }
    let target = Target {
        machine: machine.to_string(),
        port,
        device,
    };
    gate.previewable(&target)?;
    // Another machine says whether it is its hub as each request's stream
    // opens, before anything is forwarded.
    if target.machine == THIS {
        pinned(&target, gate.hub_here(&target))?;
    }
    Ok((target, path.to_string()))
}

/// Whether `path` stays on the preview as a redirect's `Location`: absolute,
/// not another host's (`//host`, `/\host`), and one line.
fn on_the_preview(path: &str) -> bool {
    path.starts_with('/')
        && !path.starts_with("//")
        && !path.starts_with("/\\")
        && !path.chars().any(char::is_control)
}

/// 303 to `path`, with `target` kept in [`COOKIE`] and the gateway's `key`
/// in [`KEY_COOKIE`], sent back only over HTTPS when `secure`.
fn see_other(
    stream: &mut impl Write,
    target: &Target,
    path: &str,
    key: &str,
    secure: bool,
) -> std::io::Result<()> {
    let secure = if secure { "; Secure" } else { "" };
    let head = format!(
        "HTTP/1.1 303 See Other\r\nLocation: {path}\r\n\
         Set-Cookie: {COOKIE}={}; Path=/; HttpOnly; SameSite=Lax\r\n\
         Set-Cookie: {KEY_COOKIE}={key}; Path=/; HttpOnly; SameSite=Lax{secure}\r\n\
         Cache-Control: no-store\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        target.cookie(key)
    );
    stream.write_all(head.as_bytes())?;
    stream.flush()
}

/// The scheme the browser reached the gateway by: what `X-Forwarded-Proto`
/// says (`tailscale serve`'s HTTPS), else `http`; lowercase.
fn scheme(request: &Request) -> String {
    request
        .header("x-forwarded-proto")
        .and_then(|proto| proto.split(',').next())
        .map_or_else(
            || "http".to_string(),
            |proto| proto.trim().to_ascii_lowercase(),
        )
}

/// Whether `request`, when it names an `Origin`, comes from a page of the
/// gateway itself as the browser sees it: its [`scheme`] and its `Host`.
fn same_origin(request: &Request) -> Result<(), String> {
    let Some(origin) = request.header("origin") else {
        return Ok(());
    };
    let scheme = scheme(request);
    let host = request.header("host").unwrap_or_default().trim();
    if !host.is_empty()
        && origin
            .trim()
            .eq_ignore_ascii_case(&format!("{scheme}://{host}"))
    {
        Ok(())
    } else {
        Err("the gateway answers only its own pages".into())
    }
}

/// Forward `request` (`rest`: what came after its head) to the preview its
/// cookie names and pass its answer on; spliced, if the dev server takes its
/// upgrade. Only from the gateway's own pages, and only with its key's
/// cookie: else nothing is read of its preview nor forwarded. The
/// connection is kept for the next request only when `persistent`, it
/// doesn't upgrade, the answer's end is known and the request's body was
/// all sent; what came after that body is where the next request begins.
fn proxy(
    client: &mut TcpStream,
    request: &Request,
    rest: Vec<u8>,
    persistent: bool,
    gate: &Gate,
    stop: &AtomicBool,
    spliced: &Spliced,
) -> Next {
    if let Err(why) = same_origin(request) {
        failed(client, (403, why));
        return Next::Close(None);
    }
    if !gate.keyed(request) {
        failed(client, (404, "not found".into()));
        return Next::Close(None);
    }
    let Some(target) = Target::of(request, &gate.key) else {
        let _ = web::send(
            client,
            409,
            "text/plain; charset=utf-8",
            b"No preview is selected: open one from Previews in Gentle Shell on your phone.",
            true,
        );
        return Next::Close(None);
    };
    if let Err(error) = gate.previewable(&target) {
        failed(client, error);
        return Next::Close(None);
    }
    if fetches_service_worker(request) {
        failed(
            client,
            (403, "service workers don't run in previews".into()),
        );
        return Next::Close(None);
    }
    let upgrade = upgrades(request);
    let body = match framing(fields(request), true) {
        Ok(Body::Empty) => Body::Empty,
        Ok(_) if upgrade => {
            failed(client, (400, "a request to upgrade carries no body".into()));
            return Next::Close(None);
        }
        Ok(body) => body,
        Err(why) => {
            failed(client, (400, why));
            return Next::Close(None);
        }
    };
    let (asked, dress) = match asks(&target, request, body) {
        Ok(asked) => asked,
        Err(error) => {
            failed(client, error);
            return Next::Close(None);
        }
    };
    if let (Some(HubAsk::Start), Some(id)) = (asked, &target.device)
        && let Err(error) = running(gate, &target, id, client, stop, spliced)
    {
        failed(client, error);
        return Next::Close(None);
    }
    let page = match dress {
        Dress::Picker => loads_page(request),
        Dress::Pinned(_) => true,
        Dress::Bare => false,
    };
    let (head, body, rest, persistent) = match (asked, &target.device) {
        // The gateway's own, in place of the browser's: nothing of that goes
        // on, nor is read as another request.
        (Some(HubAsk::Start), Some(id)) => {
            (hub_start(target.port, id), Body::Empty, Vec::new(), false)
        }
        _ => (
            forward_head(request, target.port, page),
            body,
            rest,
            persistent,
        ),
    };
    let preview = match gate.reach(&target) {
        Ok(preview) => preview,
        Err(error) => {
            failed(client, error);
            return Next::Close(None);
        }
    };
    // Cut however this ends, a body still being sent too.
    let _cutting = Cutting(preview.cut.clone());
    let Preview {
        reader,
        mut writer,
        cut,
        said_all,
    } = preview;
    // Kept, so a stop cuts it; and once stopping, nothing is forwarded.
    let Some(_kept) = spliced.add(stop, client, cut.clone()) else {
        return Next::Close(None);
    };
    if body != Body::Empty {
        let _ = client.set_read_timeout(Some(gate.body_idle));
    }
    let watched = match client.try_clone() {
        Ok(watched) => Arc::new(Watch::new(watched, body != Body::Empty)),
        Err(error) => {
            failed(
                client,
                (502, format!("could not use the connection: {error}")),
            );
            return Next::Close(None);
        }
    };
    // Done however this ends.
    let _over = Over(watched.clone());
    if writer.write_all(head.as_bytes()).is_err() {
        let why = format!(
            "port {} of {} closed the connection",
            target.port,
            target.place()
        );
        failed(client, (502, why));
        return Next::Close(None);
    }
    // Its body, and nothing after it: what follows is the next request. An
    // upgrade's early bytes wait for 101.
    let mut rest = rest;
    let mut writer = Some(writer);
    // What came after the body, once it is all sent; none if it wasn't.
    let (said, settled) = mpsc::channel::<Option<Vec<u8>>>();
    let sending = match body {
        Body::Empty => None,
        body => {
            let (Ok(from), Some(mut to)) = (client.try_clone(), writer.take()) else {
                failed(client, (502, "could not use the connection".into()));
                return Next::Close(None);
            };
            let rest = std::mem::take(&mut rest);
            let (watched, cut) = (watched.clone(), cut.clone());
            let spawned = std::thread::Builder::new()
                .name("gateway-body".into())
                .spawn(move || {
                    let from = Sender {
                        client: from,
                        stalled: false,
                    };
                    let mut incoming = Incoming::new(from, rest);
                    let sent = incoming.copy_body(body, &mut to);
                    // Not when the client left, which the watch sees, nor
                    // when the dev server takes no more: it may answer still.
                    let why = match &sent {
                        Err(_) if incoming.stream.stalled => Some(Cutoff::Stalled),
                        Err(error) if error.kind() == std::io::ErrorKind::InvalidData => {
                            Some(Cutoff::Malformed)
                        }
                        _ => None,
                    };
                    if why.is_some_and(|why| watched.cut_for(why)) {
                        cut();
                    }
                    watched.sent();
                    let _ = said.send(sent.is_ok().then(|| incoming.buffered().to_vec()));
                });
            match spawned {
                Ok(thread) => Some(thread),
                // Never sent, the request would never be watched either.
                Err(error) => {
                    let why = format!("could not send the request's body: {error}");
                    failed(client, (502, why));
                    return Next::Close(None);
                }
            }
        }
    };
    {
        let (watched, cut, deadline) = (watched.clone(), cut.clone(), gate.answer_deadline);
        let spawned = std::thread::Builder::new()
            .name("gateway-watch".into())
            .spawn(move || watch(&watched, &*cut, deadline, WATCH_TICK));
        // Unwatched, a dev server that never answers would hold it for good.
        if let Err(error) = spawned {
            let why = format!("could not watch the connection: {error}");
            failed(client, (502, why));
            return Next::Close(sending);
        }
    }
    let mut answers = Incoming::new(reader, Vec::new());
    // Kept only when its body, if any, was all sent once the answer came.
    let keep = || persistent && !upgrade && !watched.sending();
    let began = || watched.answered();
    let on = On {
        keep: &keep,
        began: &began,
        cut: &*cut,
    };
    let relayed = relay(
        client,
        &mut answers,
        request,
        target.port,
        upgrade,
        dress,
        &on,
    );
    // Before anything else reads from the client.
    watched.over();
    match relayed {
        Ok(Relayed::Upgraded) => {
            if let Some(mut writer) = writer
                && writer.write_all(&rest).is_ok()
            {
                splice(client, answers.stream, writer, &cut, said_all);
            }
            Next::Close(sending)
        }
        Ok(Relayed::Answered(true)) => match sending {
            None => Next::Keep(rest),
            Some(thread) => match settled.recv_timeout(BODY_SETTLE) {
                Ok(Some(left)) => {
                    let _ = thread.join();
                    Next::Keep(left)
                }
                _ => Next::Close(Some(thread)),
            },
        },
        Ok(Relayed::Answered(false)) | Err(None) => Next::Close(sending),
        Err(Some(why)) => {
            match watched.cutoff() {
                // Nobody to tell.
                Some(Cutoff::Left) => {}
                Some(Cutoff::Late) => {
                    let why = format!(
                        "port {} of {} did not begin its answer within {}",
                        target.port,
                        target.place(),
                        said_span(gate.answer_deadline)
                    );
                    failed(client, (504, why));
                }
                Some(Cutoff::Malformed) => {
                    let why = "the request's chunked body is malformed".to_string();
                    failed(client, (400, why));
                }
                Some(Cutoff::Stalled) => {
                    let why = format!(
                        "nothing more of the request's body came within {}",
                        said_span(gate.body_idle)
                    );
                    failed(client, (408, why));
                }
                None => failed(client, (502, why)),
            }
            Next::Close(sending)
        }
    }
}

/// A client a request's body is read from, with a read timeout.
struct Sender {
    client: TcpStream,
    /// Nothing came within it: told apart from the dev server slow to take
    /// what did, whose write times out alike.
    stalled: bool,
}

impl Read for Sender {
    fn read(&mut self, to: &mut [u8]) -> std::io::Result<usize> {
        let read = loop {
            match self.client.read(to) {
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                read => break read,
            }
        };
        self.stalled = read.as_ref().is_err_and(nothing_yet);
        read
    }
}

/// Stops its [`Watch`] once dropped.
struct Over(Arc<Watch>);

impl Drop for Over {
    fn drop(&mut self) {
        self.0.over();
    }
}

/// What [`relay`] did.
#[derive(Debug, PartialEq, Eq)]
enum Relayed {
    /// The answer, whole; whether its connection carries another request.
    Answered(bool),
    /// 101 to an upgrade, passed on: splice the connections.
    Upgraded,
}

/// Why a page load naming device `id` gets no answer: its pin couldn't go
/// in the answer.
fn unpinned(id: &str) -> String {
    format!("the page could not be pinned to device {id}")
}

/// What [`relay`] asks and says as the answer comes.
struct On<'a> {
    /// Whether the connection may carry another request after this one;
    /// asked once the final head came.
    keep: &'a dyn Fn() -> bool,
    /// The final answer's head (or 101) came.
    began: &'a dyn Fn(),
    /// Cut the dev server's connection, so a read of it ends.
    cut: &'a dyn Fn(),
}

/// Pass the dev server's answer to `request`, from `answers`, on to
/// `client`: interim answers (1xx) as they came, then the final one, as the
/// preview on `port` gives it ([`AnswerHead::for_preview`]), with its body by
/// its framing; or its 101, when `upgrade`. The connection carries another
/// request after it (`Answered(true)`, without `Connection: close`) when
/// `on` lets it ([`On::keep`]), the dev server answers in HTTP/1.1 and its
/// framing tells where the answer ends; else `Connection: close`. What it
/// goes out with is `dress`: a device hub's page is answered only with its
/// pin in it. Failing, why, while nothing of the final answer was passed on yet.
fn relay(
    client: &mut impl Write,
    answers: &mut Incoming<impl Read + Send>,
    request: &Request,
    port: u16,
    upgrade: bool,
    dress: Dress,
    on: &On,
) -> Result<Relayed, Option<String>> {
    loop {
        let mut head = answers.answer_head().map_err(Some)?;
        if (head.status == 101 && upgrade) || !(100..200).contains(&head.status) {
            (on.began)();
        }
        match head.status {
            101 if upgrade => {
                client.write_all(&head.as_it_came()).map_err(|_| None)?;
                client.write_all(answers.buffered()).map_err(|_| None)?;
                return Ok(Relayed::Upgraded);
            }
            101 => {
                let why = "the dev server switched protocols unasked".to_string();
                return Err(Some(why));
            }
            100..=199 => {
                client.write_all(&head.as_it_came()).map_err(|_| None)?;
                continue;
            }
            _ => {}
        }
        let body = if request.method == "HEAD" || matches!(head.status, 204 | 304) {
            Body::Empty
        } else {
            head.body.clone().map_err(Some)?
        };
        head.for_preview(port);
        let kept = body != Body::ToClose && head.line.starts_with(b"HTTP/1.1 ") && (on.keep)();
        let page = body != Body::Empty && head.is_page();
        let pinned = match dress {
            Dress::Pinned(id) => Some(id),
            _ => None,
        };
        if let Some(id) = pinned
            && !page
        {
            return Err(Some(unpinned(id)));
        }
        if page && (pinned.is_some() || (dress == Dress::Picker && loads_page(request))) {
            return pass_page(client, answers, &head, body, pinned, kept, on.cut);
        }
        client.write_all(&head.passed(kept)).map_err(|_| None)?;
        answers.copy_body(body, client).map_err(|_| None)?;
        let _ = client.flush();
        return Ok(Relayed::Answered(kept));
    }
}

/// Pass a page, its `body` from `answers`, on to `client` with what it goes
/// out with (the pin to device `pinned`, else the picker) in it: held whole
/// to add it and count its length anew, by `Content-Length`. One longer than
/// [`PAGE_LIMIT`], or not whole within [`PAGE_WAIT`] (rendered as it
/// streams), passes as it came: what was held, then the rest as it comes; as
/// does one cut short, and one [`with_tag`] leaves as it is. A pinned one is
/// held however long it takes, and refused (why, as a failure) when its pin
/// can't go in. `kept`: the connection carries another request after it.
/// `cut` the dev server's connection once no more of it is wanted.
fn pass_page(
    client: &mut impl Write,
    answers: &mut Incoming<impl Read + Send>,
    head: &AnswerHead,
    body: Body,
    pinned: Option<&str>,
    kept: bool,
    cut: &dyn Fn(),
) -> Result<Relayed, Option<String>> {
    let as_it_came = head.passed(kept);
    let tag = pinned.map_or_else(|| PICKER_TAG.to_vec(), pin_tag);
    std::thread::scope(|scope| {
        // Read on a thread of its own, so its time is kept here.
        let (parts, came) = mpsc::sync_channel::<Vec<u8>>(PAGE_PARTS);
        let reader = std::thread::Builder::new()
            .name("gateway-page".into())
            .spawn_scoped(scope, move || answers.copy_body(body, &mut Parts(parts)))
            .map_err(|error| Some(format!("could not read the page: {error}")))?;
        let until = Instant::now() + PAGE_WAIT;
        let mut held = Vec::new();
        // Passing on as it comes: past the limit, or late.
        let mut passing = false;
        let mut too_long = false;
        let mut written = Ok(());
        loop {
            if !passing && pinned.is_none() && Instant::now() >= until {
                passing = true;
                written = client
                    .write_all(&as_it_came)
                    .and_then(|()| client.write_all(&std::mem::take(&mut held)))
                    .and_then(|()| client.flush());
                if written.is_err() {
                    break;
                }
            }
            let part = if passing || pinned.is_some() {
                came.recv()
                    .map_err(|_| mpsc::RecvTimeoutError::Disconnected)
            } else {
                came.recv_timeout(until.saturating_duration_since(Instant::now()))
            };
            match part {
                Ok(part) if passing => {
                    written = client.write_all(&part).and_then(|()| client.flush());
                }
                Ok(part) if held.len() + part.len() <= PAGE_LIMIT => {
                    held.extend_from_slice(&part);
                }
                Ok(_) if pinned.is_some() => {
                    too_long = true;
                    break;
                }
                Ok(part) => {
                    passing = true;
                    held.extend_from_slice(&part);
                    written = client
                        .write_all(&as_it_came)
                        .and_then(|()| client.write_all(&std::mem::take(&mut held)));
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
            if written.is_err() {
                break;
            }
        }
        // Ends the reader, should it still have more to give: waiting for
        // the dev server, only its connection being cut does.
        drop(came);
        if written.is_err() || too_long {
            cut();
        }
        let copied = matches!(reader.join(), Ok(Ok(())));
        if written.is_err() {
            return Err(None);
        }
        if let Some(id) = pinned
            && too_long
        {
            return Err(Some(unpinned(id)));
        }
        if passing {
            let _ = client.flush();
            return if copied {
                Ok(Relayed::Answered(kept))
            } else {
                Err(None)
            };
        }
        let content = match (copied, body) {
            (false, _) => None,
            (true, Body::Chunked) => dechunk(&held).map(std::borrow::Cow::Owned),
            (true, _) => Some(std::borrow::Cow::Borrowed(held.as_slice())),
        };
        let page = content.and_then(|content| with_tag(&content, &tag));
        match (page, pinned) {
            (Some(page), _) => client
                .write_all(&head.framed(page.len(), kept))
                .and_then(|()| client.write_all(&page))
                .map_err(|_| None)?,
            (None, Some(id)) => return Err(Some(unpinned(id))),
            // As it came: cut short (closed), or a page to leave as it is.
            (None, None) => client
                .write_all(&head.passed(copied && kept))
                .and_then(|()| client.write_all(&held))
                .map_err(|_| None)?,
        }
        let _ = client.flush();
        if copied {
            Ok(Relayed::Answered(kept))
        } else {
            Err(None)
        }
    })
}

/// What a page's reader writes, handed as parts to whoever passes them on.
struct Parts(mpsc::SyncSender<Vec<u8>>);

impl Write for Parts {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0
            .send(bytes.to_vec())
            .map_err(|_| std::io::Error::from(std::io::ErrorKind::BrokenPipe))?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Whether `request` is the browser loading a page, one to add the picker
/// to: a document or a frame's by its `Sec-Fetch-Dest`, or without it a GET
/// that accepts `text/html`; never a HEAD nor an upgrade.
fn loads_page(request: &Request) -> bool {
    if request.method == "HEAD" || upgrades(request) {
        return false;
    }
    match request.header("sec-fetch-dest") {
        Some(dest) => ["document", "iframe", "frame"]
            .iter()
            .any(|page| dest.trim().eq_ignore_ascii_case(page)),
        None => {
            request.method == "GET"
                && request
                    .header("accept")
                    .is_some_and(|accept| accept.to_ascii_lowercase().contains("text/html"))
        }
    }
}

/// The size a chunk's line (`<hex size>[;extensions]\r\n`) gives.
fn chunk_size(line: &[u8]) -> Option<u64> {
    std::str::from_utf8(line)
        .ok()
        .and_then(|line| line.split([';', '\r', '\n']).next())
        .map(str::trim)
        .filter(|size| !size.is_empty() && size.len() <= 16)
        .and_then(|size| u64::from_str_radix(size, 16).ok())
}

/// What a chunked body (`raw`, to its trailers) carries, without its
/// framing; none when it isn't one.
fn dechunk(raw: &[u8]) -> Option<Vec<u8>> {
    let mut content = Vec::new();
    let mut rest = raw;
    loop {
        let end = rest.iter().position(|byte| *byte == b'\n')?;
        let size = usize::try_from(chunk_size(&rest[..=end])?).ok()?;
        rest = &rest[end + 1..];
        if size == 0 {
            return Some(content);
        }
        content.extend_from_slice(rest.get(..size)?);
        // Its data, and the line end after it (CRLF, or a bare LF as any
        // line here may end), nothing else.
        let after = &rest[size..];
        rest = after
            .strip_prefix(b"\r\n")
            .or_else(|| after.strip_prefix(b"\n"))?;
    }
}

/// A tag of a page: where it starts and ends (past its `>`), whether it
/// closes, its name, and its attributes as written, quotes aside.
pub(crate) struct Tag<'a> {
    start: usize,
    pub(crate) end: usize,
    pub(crate) closing: bool,
    pub(crate) name: &'a [u8],
    attributes: Vec<(&'a [u8], &'a [u8])>,
}

/// The elements whose content is text: no tag is in it but their own end.
const RAW_TEXT: [&[u8]; 9] = [
    b"script",
    b"style",
    b"title",
    b"textarea",
    b"noscript",
    b"iframe",
    b"xmp",
    b"noembed",
    b"noframes",
];

/// Whether `byte` is white space in HTML.
fn is_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | b'\x0c')
}

/// Where the first byte of `page` at or after `from` that `is` so is.
fn next(page: &[u8], from: usize, is: impl Fn(u8) -> bool) -> Option<usize> {
    let after = page.get(from..)?;
    Some(from + after.iter().position(|byte| is(*byte))?)
}

/// The tag whose `<` is at `start` in `page`, which a name follows; none
/// when the page ends within it.
fn tag_at(page: &[u8], start: usize) -> Option<Tag<'_>> {
    let closing = page.get(start + 1) == Some(&b'/');
    let named = start + 1 + usize::from(closing);
    let mut at = next(page, named, |b| is_space(b) || b == b'/' || b == b'>')?;
    let name = &page[named..at];
    let mut attributes = Vec::new();
    loop {
        at = next(page, at, |b| !is_space(b) && b != b'/')?;
        if page[at] == b'>' {
            return Some(Tag {
                start,
                end: at + 1,
                closing,
                name,
                attributes,
            });
        }
        let ends = |b| is_space(b) || matches!(b, b'/' | b'>' | b'=');
        let end = next(page, at + 1, ends)?;
        let attribute = &page[at..end];
        let mut value = &page[..0];
        at = next(page, end, |b| !is_space(b))?;
        if page[at] == b'=' {
            at = next(page, at + 1, |b| !is_space(b))?;
            let quote = page[at];
            let (from, to) = if quote == b'"' || quote == b'\'' {
                (at + 1, next(page, at + 1, |b| b == quote)?)
            } else {
                (at, next(page, at, |b| is_space(b) || b == b'>')?)
            };
            value = &page[from..to];
            // Past its closing quote.
            at = to + (from - at);
        }
        attributes.push((attribute, value));
    }
}

/// Where the comment whose `<!--` is at `start` in `page` ends; none when
/// the page does first.
fn comment_end(page: &[u8], start: usize) -> Option<usize> {
    // `<!-->` and `<!--->` are whole ones.
    let ended = |at: usize| {
        if page[at..].starts_with(b"-->") {
            Some(at + 3)
        } else {
            (at >= start + 4 && page[at..].starts_with(b"--!>")).then_some(at + 4)
        }
    };
    (start + 2..page.len()).find_map(ended)
}

/// Give `each` the tags of `page`, in order, while it says to go on: not
/// what looks like one in a comment, in an attribute or in the text of a
/// [`RAW_TEXT`] element.
pub(crate) fn each_tag<'a>(page: &'a [u8], mut each: impl FnMut(&Tag<'a>) -> bool) {
    let mut at = 0;
    while let Some(start) = next(page, at, |b| b == b'<') {
        let after = &page[start + 1..];
        let end = if after.starts_with(b"!--") {
            comment_end(page, start)
        } else if after
            .strip_prefix(b"/")
            .unwrap_or(after)
            .first()
            .is_some_and(u8::is_ascii_alphabetic)
        {
            let Some(tag) = tag_at(page, start) else {
                return;
            };
            if !each(&tag) {
                return;
            }
            if !tag.closing
                && RAW_TEXT
                    .iter()
                    .any(|raw| tag.name.eq_ignore_ascii_case(raw))
            {
                raw_text_end(page, tag.end, tag.name)
            } else {
                Some(tag.end)
            }
        } else if matches!(after.first(), Some(b'!' | b'?' | b'/')) {
            // A doctype, or what browsers take as a comment.
            next(page, start, |b| b == b'>').map(|end| end + 1)
        } else {
            Some(start + 1)
        };
        let Some(end) = end else {
            return;
        };
        at = end;
    }
}

/// Where the closing tag of the `name` element whose text starts at `from`
/// in `page` is; none when it is never closed.
pub(crate) fn raw_text_end(page: &[u8], from: usize, name: &[u8]) -> Option<usize> {
    let closes = |at: &usize| {
        page[*at..].starts_with(b"</")
            && page
                .get(at + 2..at + 2 + name.len())
                .is_some_and(|named| named.eq_ignore_ascii_case(name))
            && page
                .get(at + 2 + name.len())
                .is_some_and(|byte| is_space(*byte) || matches!(byte, b'/' | b'>'))
    };
    (from..page.len()).find(closes)
}

/// Whether `tag`, a `<meta>`, sets the page's Content Security Policy; one
/// whose `http-equiv` has a character reference may, so it counts.
fn sets_policy(tag: &Tag) -> bool {
    tag.attributes
        .iter()
        .any(|(name, value)| name.eq_ignore_ascii_case(HTTP_EQUIV) && names_policy(value))
}

const HTTP_EQUIV: &[u8] = b"http-equiv";
const POLICY: &[u8] = b"content-security-policy";

/// Whether an `http-equiv` of `value` is, or may be, a policy's.
fn names_policy(value: &[u8]) -> bool {
    value.contains(&b'&') || value.trim_ascii().eq_ignore_ascii_case(POLICY)
}

/// Whether any `http-equiv` in `text`, be it in a tag or not, has a policy's
/// value ([`names_policy`]), as far as that name is long: nothing is read
/// again.
fn may_set_policy(text: &[u8]) -> bool {
    text.windows(HTTP_EQUIV.len())
        .enumerate()
        .filter(|(_, name)| name.eq_ignore_ascii_case(HTTP_EQUIV))
        .any(|(at, name)| {
            let around = |b: u8| is_space(b) || matches!(b, b'=' | b'"' | b'\'');
            next(text, at + name.len(), |b| !around(b)).is_some_and(|from| {
                let value = &text[from..text.len().min(from + POLICY.len())];
                let end = next(value, 0, |b| around(b) || b == b'>');
                names_policy(&value[..end.unwrap_or(value.len())])
            })
        })
}

/// Whether what follows `tag`, open in `page`, may not be what
/// [`each_tag`] says: a `<template>` holds tags of its own, closed by its
/// end even within a text, as `<noscript>` may; and a script that opens a
/// comment may go on past its `</script>`.
fn unsure_after(page: &[u8], tag: &Tag) -> bool {
    let is = |name: &[u8]| !tag.closing && tag.name.eq_ignore_ascii_case(name);
    is(b"template")
        || is(b"noscript")
        || is(b"script") && {
            let end = raw_text_end(page, tag.end, tag.name).unwrap_or(page.len());
            page[tag.end..end].windows(4).any(|text| text == b"<!--")
        }
}

/// `page` with `tag` right after its `<head>`, else just before its
/// `</head>`, else at its start, past a byte order mark, comments and a
/// doctype (which must stay first, or the page renders in quirks mode). None
/// for a page to leave as it is: one that sets a policy of its own in its
/// head ([`sets_policy`]), which binds only what comes after it, so the
/// picker would get past it; one that may, where the scan can't be sure
/// ([`unsure_after`], [`may_set_policy`]); or one in UTF-16, as its byte
/// order mark says.
fn with_tag(page: &[u8], tag: &[u8]) -> Option<Vec<u8>> {
    if page.starts_with(b"\xFE\xFF") || page.starts_with(b"\xFF\xFE") {
        return None;
    }
    let (mut opened, mut closed, mut policy) = (None, None, false);
    // To its body: after `</head>` too, a `<meta>` goes in the head.
    each_tag(page, |found| {
        let is = |name: &[u8]| found.name.eq_ignore_ascii_case(name);
        if is(b"head") && !found.closing {
            opened = opened.or(Some(found.end));
        } else if is(b"head") {
            closed = closed.or(Some(found.start));
        } else if is(b"meta") && !found.closing {
            policy |= sets_policy(found);
        }
        if unsure_after(page, found) {
            policy = may_set_policy(&page[found.end..]);
            return false;
        }
        !policy && !is(b"body")
    });
    if policy {
        return None;
    }
    let at = opened.or(closed).unwrap_or_else(|| first_place(page));
    let mut picked = Vec::with_capacity(page.len() + tag.len());
    picked.extend_from_slice(&page[..at]);
    picked.extend_from_slice(tag);
    picked.extend_from_slice(&page[at..]);
    Some(picked)
}

/// Where a page with no `<head>` tag may take one more first: past a byte
/// order mark, white space, comments and a doctype.
fn first_place(page: &[u8]) -> usize {
    let mut at = if page.starts_with(b"\xEF\xBB\xBF") {
        3
    } else {
        0
    };
    loop {
        let Some(start) = next(page, at, |b| !is_space(b)) else {
            return at;
        };
        let after = &page[start..];
        let doctype = after
            .get(..9)
            .is_some_and(|start| start.eq_ignore_ascii_case(b"<!doctype"));
        let end = if after.starts_with(b"<!--") {
            comment_end(page, start)
        } else if doctype {
            next(page, start, |b| b == b'>').map(|end| end + 1)
        } else {
            None
        };
        match end {
            Some(end) => at = end,
            None => return at,
        }
        if doctype {
            return at;
        }
    }
}

/// How a message's body is framed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Body {
    Empty,
    Length(u64),
    Chunked,
    /// Until the sender closes: an answer only.
    ToClose,
}

/// How the body of a message with `headers` is framed: a request's must say
/// (a length, or chunked last, never both); an answer's may run until the
/// dev server closes. Why it can't be told.
fn framing<'a>(
    headers: impl Iterator<Item = (&'a str, &'a [u8])>,
    request: bool,
) -> Result<Body, String> {
    let unclear = || "a body whose length can't be told".to_string();
    let (mut chunked, mut length) = (None::<bool>, None::<u64>);
    for (name, value) in headers {
        // Only these two are text here: another's bytes are its own matter.
        let text = || std::str::from_utf8(value).map_err(|_| unclear());
        if name.eq_ignore_ascii_case("transfer-encoding") {
            let value = text()?;
            if let Some(last) = value.split(',').map(str::trim).rfind(|c| !c.is_empty()) {
                chunked = Some(last.eq_ignore_ascii_case("chunked"));
            }
        } else if name.eq_ignore_ascii_case("content-length") {
            for given in text()?.split(',').map(str::trim) {
                let given = Some(given)
                    .filter(|given| !given.is_empty() && given.bytes().all(|b| b.is_ascii_digit()))
                    .and_then(|given| given.parse::<u64>().ok())
                    .ok_or_else(unclear)?;
                if length.is_some_and(|length| length != given) {
                    return Err(unclear());
                }
                length = Some(given);
            }
        }
    }
    let by_length = |length: u64| {
        if length == 0 {
            Body::Empty
        } else {
            Body::Length(length)
        }
    };
    match (request, chunked, length) {
        (true, Some(_), Some(_)) | (true, Some(false), None) => Err(unclear()),
        (_, Some(true), _) => Ok(Body::Chunked),
        (false, Some(false), _) => Ok(Body::ToClose),
        (_, None, Some(length)) => Ok(by_length(length)),
        (true, None, None) => Ok(Body::Empty),
        (false, None, None) => Ok(Body::ToClose),
    }
}

/// An answer's head from the dev server.
struct AnswerHead {
    status: u16,
    /// Its status line, as it came.
    line: Vec<u8>,
    /// Its headers but those its `Connection` names
    /// ([`named_by_connection`]).
    headers: Vec<(String, Vec<u8>)>,
    body: Result<Body, String>,
}

impl AnswerHead {
    fn of(parsed: &httparse::Response, raw: &[u8]) -> Self {
        let line = raw
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(raw.len(), |end| end + 1);
        let status = parsed.code.unwrap_or_default();
        let headers = || parsed.headers.iter().map(|h| (h.name, h.value));
        let named = named_by_connection(headers(), status == 101);
        Self {
            status,
            line: raw[..line].to_vec(),
            headers: headers()
                .filter(|(name, _)| !named.contains(&name.to_ascii_lowercase()))
                .map(|(name, value)| (name.to_string(), value.to_vec()))
                .collect(),
            body: framing(headers(), false),
        }
    }

    /// An interim answer or a 101 as passed on: its `Connection` and what
    /// goes with it too.
    fn as_it_came(&self) -> Vec<u8> {
        let mut head = self.line.clone();
        for (name, value) in &self.headers {
            write_header(&mut head, name, value);
        }
        head.extend_from_slice(b"\r\n");
        head
    }

    /// Make it the preview's on `port`, seen through the gateway: never
    /// stored (`Cache-Control: no-store` for the dev server's own
    /// [`CACHING`] headers), since every preview has the same URLs; and a
    /// `Location` on that dev server a path here ([`path_on`]).
    fn for_preview(&mut self, port: u16) {
        self.headers
            .retain(|(name, _)| !CACHING.iter().any(|own| name.eq_ignore_ascii_case(own)));
        for (name, value) in &mut self.headers {
            if name.eq_ignore_ascii_case("location")
                && let Some(path) = path_on(value, port)
            {
                *value = path;
            }
        }
        self.headers
            .push(("Cache-Control".into(), b"no-store".to_vec()));
    }

    /// As passed on: its connection's own headers left out, and
    /// `Connection: close` unless its connection is `kept` for another
    /// request. Chunked, its `Content-Length` too, if it says one: the
    /// chunks tell where it ends (RFC 9112 §6.3), and a client must not
    /// be told otherwise.
    fn passed(&self, kept: bool) -> Vec<u8> {
        let left_out: &[&str] = if self.body == Ok(Body::Chunked) {
            &["content-length"]
        } else {
            &[]
        };
        self.rebuilt(left_out, "", kept)
    }

    /// Its status line and headers but its connection's own and `left_out`,
    /// then `added`, and `Connection: close` unless `kept`.
    fn rebuilt(&self, left_out: &[&str], added: &str, kept: bool) -> Vec<u8> {
        let mut head = self.line.clone();
        for (name, value) in &self.headers {
            if HOP_BY_HOP
                .iter()
                .chain(left_out)
                .any(|hop| name.eq_ignore_ascii_case(hop))
            {
                continue;
            }
            write_header(&mut head, name, value);
        }
        head.extend_from_slice(added.as_bytes());
        if !kept {
            head.extend_from_slice(b"Connection: close\r\n");
        }
        head.extend_from_slice(b"\r\n");
        head
    }

    /// As passed on with a body of `length` bytes in place of its own.
    fn framed(&self, length: usize, kept: bool) -> Vec<u8> {
        self.rebuilt(
            &["content-length", "transfer-encoding"],
            &format!("Content-Length: {length}\r\n"),
            kept,
        )
    }

    /// The values of its headers called `name`.
    fn values<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a [u8]> {
        self.headers
            .iter()
            .filter(move |(given, _)| given.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_slice())
    }

    /// Whether it answers with a whole page the picker can be added to: 2xx
    /// with a body of its own (not 204, 205 nor a part, 206), one
    /// `Content-Type` `text/html` in an encoding ASCII is part of
    /// ([`reads_ascii`]), in plain bytes: neither its content coded nor its
    /// transfer, but in chunks.
    fn is_page(&self) -> bool {
        let mut kinds = self.values("content-type");
        let html = match (kinds.next(), kinds.next()) {
            (Some(kind), None) => {
                let mut parts = kind.split(|byte| *byte == b';');
                parts
                    .next()
                    .is_some_and(|kind| kind.trim_ascii().eq_ignore_ascii_case(b"text/html"))
                    && reads_ascii(parts)
            }
            _ => false,
        };
        let mut transfer = self
            .values("transfer-encoding")
            .flat_map(|codings| codings.split(|byte| *byte == b','))
            .map(<[u8]>::trim_ascii)
            .filter(|coding| !coding.is_empty());
        let chunked = transfer
            .next()
            .is_none_or(|coding| coding.eq_ignore_ascii_case(b"chunked"))
            && transfer.next().is_none();
        let plain = self.values("content-encoding").all(|coding| {
            let coding = coding.trim_ascii();
            coding.is_empty() || coding.eq_ignore_ascii_case(b"identity")
        });
        (200..300).contains(&self.status)
            && !matches!(self.status, 204..=206)
            && html
            && plain
            && chunked
    }
}

/// The encodings of a page that read ASCII bytes as ASCII, by how their
/// names start; any other (UTF-16, ISO-2022-JP…) may not.
const ASCII_CHARSETS: [&str; 14] = [
    "utf-8",
    "utf8",
    "us-ascii",
    "ascii",
    "iso-8859-",
    "iso8859-",
    "latin1",
    "windows-",
    "euc-",
    "gb",
    "big5",
    "shift_jis",
    "koi8-",
    "macintosh",
];

/// Whether a page with the `Content-Type` `parameters` reads ASCII bytes as
/// ASCII, so some can be added to it: its `charset` is one of
/// [`ASCII_CHARSETS`], or it names none.
fn reads_ascii<'a>(mut parameters: impl Iterator<Item = &'a [u8]>) -> bool {
    let charset = parameters.find_map(|parameter| {
        let parameter = String::from_utf8_lossy(parameter).to_ascii_lowercase();
        let (name, value) = parameter.split_once('=')?;
        (name.trim() == "charset").then(|| value.trim().trim_matches('"').to_string())
    });
    charset.is_none_or(|charset| {
        ASCII_CHARSETS
            .iter()
            .any(|known| charset.starts_with(known))
    })
}

/// Add the header `name` with `value`, as it is, to `head`.
fn write_header(head: &mut Vec<u8>, name: &str, value: &[u8]) {
    head.extend_from_slice(name.as_bytes());
    head.extend_from_slice(b": ");
    head.extend_from_slice(value);
    head.extend_from_slice(b"\r\n");
}

/// The path of a `Location` that names the dev server on `port` as this
/// machine reaches it (`http[s]://<localhost|127.0.0.1|[::1]>:<port>`, the
/// port a number, or its scheme's own unsaid), which the phone would look
/// for on itself; none for any other, a path or another host's.
fn path_on(location: &[u8], port: u16) -> Option<Vec<u8>> {
    let location = location.trim_ascii();
    let (usual, rest) = [(&b"http://"[..], 80), (b"https://", 443)]
        .into_iter()
        .find_map(|(scheme, usual)| {
            let (given, rest) = location.split_at_checked(scheme.len())?;
            given.eq_ignore_ascii_case(scheme).then_some((usual, rest))
        })?;
    let end = rest.iter().position(|byte| b"/?#".contains(byte));
    let (authority, path) = rest.split_at(end.unwrap_or(rest.len()));
    let authority = std::str::from_utf8(authority).ok()?.to_ascii_lowercase();
    let given = ["localhost", "127.0.0.1", "[::1]"]
        .iter()
        .find_map(|host| authority.strip_prefix(host))?;
    let given = match given {
        "" | ":" => usual,
        given => given
            .strip_prefix(':')
            // `parse` takes a `+` too.
            .filter(|port| port.bytes().all(|byte| byte.is_ascii_digit()))?
            .parse()
            .ok()?,
    };
    if given != port {
        return None;
    }
    // `//host` would be another host's (browsers read `\` as `/`, and skip
    // tabs): `/.//host` is that path here.
    let mut after = path.iter().skip(1).filter(|byte| **byte != b'\t');
    let lead: &[u8] = match (path.first(), after.next()) {
        (Some(b'/'), Some(b'/' | b'\\')) => b"/.",
        (Some(b'/'), _) => b"",
        _ => b"/",
    };
    Some([lead, path].concat())
}

/// What arrives on a connection, past what was read already (`buffer` from
/// `at`).
struct Incoming<R> {
    stream: R,
    buffer: Vec<u8>,
    at: usize,
}

impl<R: Read> Incoming<R> {
    fn new(stream: R, buffer: Vec<u8>) -> Self {
        Self {
            stream,
            buffer,
            at: 0,
        }
    }

    fn buffered(&self) -> &[u8] {
        &self.buffer[self.at..]
    }

    /// Read more after what is buffered, what was read already let go;
    /// false at its end.
    fn more(&mut self) -> std::io::Result<bool> {
        self.buffer.drain(..self.at);
        self.at = 0;
        let mut chunk = [0u8; 16 * 1024];
        let read = self.stream.read(&mut chunk)?;
        self.buffer.extend_from_slice(&chunk[..read]);
        Ok(read > 0)
    }

    /// Read more, failing at its end.
    fn more_or_end(&mut self) -> std::io::Result<()> {
        if self.more()? {
            Ok(())
        } else {
            Err(std::io::ErrorKind::UnexpectedEof.into())
        }
    }

    /// The next answer head; why it isn't one.
    fn answer_head(&mut self) -> Result<AnswerHead, String> {
        loop {
            let complete = {
                let mut headers = [httparse::EMPTY_HEADER; ANSWER_HEADERS];
                let mut parsed = httparse::Response::new(&mut headers);
                match parsed.parse(self.buffered()) {
                    Ok(httparse::Status::Complete(length)) => {
                        Some((AnswerHead::of(&parsed, &self.buffered()[..length]), length))
                    }
                    Ok(httparse::Status::Partial) if self.buffered().len() < ANSWER_HEAD_LIMIT => {
                        None
                    }
                    Ok(httparse::Status::Partial) | Err(httparse::Error::TooManyHeaders) => {
                        return Err("the dev server's answer head is too long".into());
                    }
                    Err(_) => return Err("the dev server did not answer in HTTP".into()),
                }
            };
            if let Some((head, length)) = complete {
                self.at += length;
                return Ok(head);
            }
            if !matches!(self.more(), Ok(true)) {
                return Err("the dev server closed the connection without answering".into());
            }
        }
    }

    /// Copy `body` to `to`, as framed.
    fn copy_body(&mut self, body: Body, to: &mut impl Write) -> std::io::Result<()> {
        match body {
            Body::Empty => Ok(()),
            Body::Length(length) => self.copy(length, to),
            Body::Chunked => self.copy_chunked(to),
            Body::ToClose => loop {
                if self.buffered().is_empty() && !self.more()? {
                    return Ok(());
                }
                to.write_all(self.buffered())?;
                self.at = self.buffer.len();
            },
        }
    }

    /// Copy exactly `length` bytes to `to`.
    fn copy(&mut self, mut length: u64, to: &mut impl Write) -> std::io::Result<()> {
        while length > 0 {
            if self.buffered().is_empty() {
                self.more_or_end()?;
            }
            let take = self
                .buffered()
                .len()
                .min(usize::try_from(length).unwrap_or(usize::MAX));
            to.write_all(&self.buffered()[..take])?;
            self.at += take;
            length -= take as u64;
        }
        Ok(())
    }

    /// Copy one line, its end included, to `to`; the line.
    fn copy_line(&mut self, to: &mut impl Write) -> std::io::Result<Vec<u8>> {
        loop {
            if let Some(end) = self.buffered().iter().position(|byte| *byte == b'\n') {
                let line = self.buffered()[..=end].to_vec();
                to.write_all(&line)?;
                self.at += end + 1;
                return Ok(line);
            }
            if self.buffered().len() > LINE_LIMIT {
                return Err(std::io::ErrorKind::InvalidData.into());
            }
            self.more_or_end()?;
        }
    }

    /// Copy a chunked body, to its last chunk and trailers, to `to`.
    fn copy_chunked(&mut self, to: &mut impl Write) -> std::io::Result<()> {
        loop {
            let line = self.copy_line(to)?;
            let size = chunk_size(&line).ok_or(std::io::ErrorKind::InvalidData)?;
            if size == 0 {
                // Trailers, to the empty line.
                while !matches!(self.copy_line(to)?.as_slice(), b"\r\n" | b"\n") {}
                return Ok(());
            }
            // Its data, and the line end after it (CRLF, or a bare LF as
            // any line here may end), nothing else.
            self.copy(size, to)?;
            if !matches!(self.copy_line(to)?.as_slice(), b"\r\n" | b"\n") {
                return Err(std::io::ErrorKind::InvalidData.into());
            }
        }
    }
}

/// This machine's `port`, on `127.0.0.1` or else `::1`.
fn connect(port: u16) -> Option<TcpStream> {
    [
        SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
        SocketAddr::from((Ipv6Addr::LOCALHOST, port)),
    ]
    .iter()
    .find_map(|address| TcpStream::connect_timeout(address, CONNECT_DEADLINE).ok())
}

/// Whether `request` asks to switch protocols (a WebSocket): an `Upgrade`,
/// and `upgrade` among its `Connection` options.
fn upgrades(request: &Request) -> bool {
    request.header("upgrade").is_some()
        && connection_options(fields(request)).any(|option| option == "upgrade")
}

/// `request`'s headers, their values as bytes.
fn fields(request: &Request) -> impl Iterator<Item = (&str, &[u8])> {
    let headers = request.headers.iter();
    headers.map(|(name, value)| (name.as_str(), value.as_bytes()))
}

/// The options of every `Connection` among `headers`, in lowercase.
fn connection_options<'a>(
    headers: impl Iterator<Item = (&'a str, &'a [u8])>,
) -> impl Iterator<Item = String> {
    headers
        .filter(|(name, _)| name.eq_ignore_ascii_case("connection"))
        .flat_map(|(_, options)| options.split(|byte| *byte == b','))
        .map(|option| String::from_utf8_lossy(option.trim_ascii()).to_ascii_lowercase())
}

/// The headers a message's `Connection` names, in lowercase: about that
/// connection only (RFC 9110 §7.6.1), so not passed on. Never the ones that
/// say whom a request is for or where a body ends, nor, when it `upgrade`s,
/// the ones that do that.
fn named_by_connection<'a>(
    headers: impl Iterator<Item = (&'a str, &'a [u8])>,
    upgrade: bool,
) -> Vec<String> {
    connection_options(headers)
        .filter(|name| match name.as_str() {
            "host" | "content-length" | "transfer-encoding" => false,
            "connection" | "upgrade" => !upgrade,
            _ => true,
        })
        .collect()
}

/// Whether `request` fetches a service worker's script: it carries a
/// `Service-Worker` header (browsers send `Service-Worker: script`),
/// whatever its value. One registered at the gateway's root would see every
/// request of its origin, the key-bearing `/__gentle/open` too.
fn fetches_service_worker(request: &Request) -> bool {
    request
        .headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("service-worker"))
}

/// `request`'s head as the dev server on `port` gets it: as if made on this
/// machine, without what only the gateway reads (its cookies, the key's
/// too), what says it came from elsewhere (its public host would contradict
/// `Host` and `Origin`), what a `GET` or `HEAD` asks about an answer the
/// browser stored, perhaps another preview's, nor what its `Connection` names
/// ([`named_by_connection`]). A `page` is asked for in plain bytes, so what
/// it goes out with can be added.
fn forward_head(request: &Request, port: u16, page: bool) -> String {
    let upgrade = upgrades(request);
    let named = named_by_connection(fields(request), upgrade);
    // Of any other method, they say when to write.
    let reads = matches!(request.method.as_str(), "GET" | "HEAD");
    let mut head = format!("{} {} HTTP/1.1\r\n", request.method, request.target);
    for (name, value) in &request.headers {
        let lower = name.to_ascii_lowercase();
        if named.contains(&lower) {
            continue;
        }
        let value = match lower.as_str() {
            "host" => format!("localhost:{port}"),
            "origin" => format!("http://localhost:{port}"),
            "cookie" => {
                let kept = value
                    .split(';')
                    .map(str::trim)
                    .filter(|pair| {
                        let name = pair.split_once('=').map_or(*pair, |(name, _)| name);
                        !pair.is_empty() && ![COOKIE, KEY_COOKIE].contains(&name.trim())
                    })
                    .collect::<Vec<_>>();
                if kept.is_empty() {
                    continue;
                }
                kept.join("; ")
            }
            "connection" | "keep-alive" | "proxy-connection" if !upgrade => continue,
            "accept-encoding" if page => continue,
            "forwarded" => continue,
            "if-none-match" | "if-modified-since" if reads => continue,
            proxy if proxy.starts_with("tailscale-") || proxy.starts_with("x-forwarded-") => {
                continue;
            }
            _ => value.clone(),
        };
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    if page {
        head.push_str("Accept-Encoding: identity\r\n");
    }
    if !upgrade {
        head.push_str("Connection: close\r\n");
    }
    head.push_str("\r\n");
    head
}

/// Copy bytes both ways between `client` and the preview (`from_upstream`,
/// `to_upstream`) as they come, until the preview closes, [`SPLICE_LEFT`]
/// passed since the client did (or said it sends no more), or the gateway
/// stops; then `cut` the preview.
fn splice(
    client: &TcpStream,
    mut from_upstream: Box<dyn Read + Send>,
    mut to_upstream: Box<dyn Write + Send>,
    cut: &Cut,
    said_all: Cut,
) {
    let Ok(mut from_client) = client.try_clone() else {
        return;
    };
    // Dropped once the preview said all it will.
    let (done, finished) = mpsc::channel::<()>();
    let late = cut.clone();
    let up = std::thread::Builder::new()
        .name("gateway-up".into())
        .spawn(move || {
            let mut chunk = [0u8; 16 * 1024];
            loop {
                match from_client.read(&mut chunk) {
                    Ok(read @ 1..) if to_upstream.write_all(&chunk[..read]).is_ok() => {}
                    // The watch's read timeout, still on it: only quiet.
                    Err(error) if nothing_yet(&error) => {}
                    _ => break,
                }
            }
            drop(to_upstream);
            // The client said all it will: the dev server may answer still.
            said_all();
            if finished.recv_timeout(SPLICE_LEFT) == Err(mpsc::RecvTimeoutError::Timeout) {
                late();
            }
        });
    let Ok(up) = up else {
        return;
    };
    let mut to_client = client;
    let _ = std::io::copy(&mut from_upstream, &mut to_client);
    drop(done);
    let _ = client.shutdown(Shutdown::Both);
    cut();
    let _ = up.join();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(head: &str) -> Request {
        web::parse_head(head.as_bytes()).unwrap().unwrap().1
    }

    #[test]
    fn a_request_goes_to_the_preview_as_if_made_on_this_machine() {
        let plain = request(
            "GET /a%20b?x=%2F HTTP/1.1\r\nhost: box.tail1.ts.net\r\n\
             Tailscale-User-Login: me@example.com\r\nTAILSCALE-USER-NAME: Me\r\n\
             X-Forwarded-Host: box.tail1.ts.net:8443\r\nx-forwarded-proto: https\r\n\
             X-Forwarded-For: 100.101.1.2\r\nForwarded: for=100.101.1.2;proto=https\r\n\
             IF-NONE-MATCH: \"a\"\r\nIf-Modified-Since: Thu, 01 Jan 2026 00:00:00 GMT\r\n\
             X-Forward: kept\r\nIf-Match: \"b\"\r\n\
             Origin: https://box.tail1.ts.net:8443\r\nCookie: a=1; __gentle_target=this:5173\r\n\
             cookie: __gentle_target=x:1; __gentle_key=k\r\nConnection: keep-alive\r\nKeep-Alive: 5\r\n\
             Accept: */*\r\n\r\n",
        );
        assert_eq!(
            forward_head(&plain, 5173, false),
            "GET /a%20b?x=%2F HTTP/1.1\r\nhost: localhost:5173\r\n\
             X-Forward: kept\r\nIf-Match: \"b\"\r\n\
             Origin: http://localhost:5173\r\nCookie: a=1\r\nAccept: */*\r\n\
             Connection: close\r\n\r\n"
        );
        let upgrade = request(
            "GET /hmr HTTP/1.1\r\nHost: localhost:47473\r\nConnection: keep-alive, Upgrade\r\n\
             Upgrade: websocket\r\n\r\n",
        );
        assert!(upgrades(&upgrade));
        assert_eq!(
            forward_head(&upgrade, 3000, false),
            "GET /hmr HTTP/1.1\r\nHost: localhost:3000\r\n\
             Connection: keep-alive, Upgrade\r\nUpgrade: websocket\r\n\r\n"
        );
        // Several Connection fields say what one would.
        let upgrade = request(
            "GET /hmr HTTP/1.1\r\nHost: localhost:47473\r\nConnection: keep-alive\r\n\
             Upgrade: websocket\r\nconnection: UPGRADE\r\n\r\n",
        );
        assert!(upgrades(&upgrade));
        assert_eq!(
            forward_head(&upgrade, 3000, false),
            "GET /hmr HTTP/1.1\r\nHost: localhost:3000\r\nConnection: keep-alive\r\n\
             Upgrade: websocket\r\nconnection: UPGRADE\r\n\r\n"
        );
        // An Upgrade the connection doesn't ask for is no upgrade.
        assert!(!upgrades(&request(
            "GET / HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\n\r\n"
        )));
    }

    /// `named` (`<encoded machine>:<port>`) signed with [`KEY`], computed
    /// here apart from [`Target::cookie`]: HMAC-SHA256 keyed by the key's
    /// text, in lowercase hex, after a `:`.
    fn signed(named: &str) -> String {
        let key = hmac::Key::new(hmac::HMAC_SHA256, KEY.as_bytes());
        let signature = hmac::sign(&key, named.as_bytes());
        let hex: String = signature
            .as_ref()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        format!("{named}:{hex}")
    }

    /// The preview is read from its cookie only as the gateway signed it
    /// with its key, and written back the same.
    #[test]
    fn the_preview_is_read_from_its_cookie_only_as_the_gateway_signed_it() {
        let of =
            |cookies: &str| Target::of(&request(&format!("GET / HTTP/1.1\r\n{cookies}\r\n")), KEY);
        let this = Target {
            machine: "this".into(),
            port: 5173,
            device: None,
        };
        // HMAC-SHA256 of `this:5173` keyed by KEY's text, as any HMAC tool
        // computes it.
        let signature = "bca4d4801600d30c1218c4e8b62ad4338c3ffd93e03b7a61c41233521d97cf36";
        assert_eq!(this.cookie(KEY), format!("this:5173:{signature}"));
        assert_eq!(this.cookie(KEY), signed("this:5173"));
        assert_eq!(
            of(&format!(
                "Cookie: a=1;__gentle_target=this:5173:{signature} ; b=2\r\n"
            )),
            Some(this.clone())
        );
        assert_eq!(
            of(&format!(
                "Cookie: a=1\r\ncookie: __gentle_target=this:5173:{signature}\r\n"
            )),
            Some(this.clone())
        );
        let remote = Target {
            machine: "ssh://me@box:22".into(),
            port: 8081,
            device: None,
        };
        assert_eq!(remote.cookie(KEY), signed("ssh%3A%2F%2Fme%40box%3A22:8081"));
        assert_eq!(
            of(&format!(
                "Cookie: __gentle_target={}\r\n",
                remote.cookie(KEY)
            )),
            Some(remote)
        );

        // Unsigned, tampered with, or signed with another key: none.
        let last = if signature.ends_with('0') { '1' } else { '0' };
        let other_key = format!("{}{last}", &KEY[..63]);
        let tampered = [
            "this:5173".to_string(),
            format!("this:5174:{signature}"),
            format!("that:5173:{signature}"),
            format!("THIS:5173:{signature}"),
            format!("this:5173:{}{last}", &signature[..63]),
            format!("this:5173:{}", &signature[..63]),
            format!("this:5173:{signature}0"),
            format!("this:5173:{}", signature.to_ascii_uppercase()),
            format!("this:5173:{signature}:{signature}"),
            "this:5173:".to_string(),
            this.cookie(&other_key),
        ];
        for forged in &tampered {
            assert_eq!(
                of(&format!("Cookie: __gentle_target={forged}\r\n")),
                None,
                "{forged}"
            );
        }
        // Only forged ones, however many: none.
        assert_eq!(
            of(&format!(
                "Cookie: __gentle_target={}\r\n",
                tampered.join("; __gentle_target=")
            )),
            None
        );
        // A forged one first (a page's own, for a path of its own, which the
        // browser sends first) is skipped: the first signed one wins.
        let other = Target {
            machine: "this".into(),
            port: 3000,
            device: None,
        };
        for forged in &tampered {
            assert_eq!(
                of(&format!(
                    "Cookie: __gentle_target={forged}; __gentle_target={}\r\n",
                    this.cookie(KEY)
                )),
                Some(this.clone()),
                "{forged}"
            );
            assert_eq!(
                of(&format!(
                    "Cookie: __gentle_target={forged}\r\nCookie: __gentle_target={}\r\n",
                    this.cookie(KEY)
                )),
                Some(this.clone()),
                "{forged}"
            );
        }
        assert_eq!(
            of(&format!(
                "Cookie: __gentle_target={}; __gentle_target={}\r\n",
                other.cookie(KEY),
                this.cookie(KEY)
            )),
            Some(other)
        );

        // Signed, but not as the gateway writes it: no raw separators,
        // spaces nor line breaks, encoded or not; a port, a machine.
        for none in [
            String::new(),
            "Cookie: a=1\r\n".into(),
            format!("Cookie: __gentle_target={}\r\n", signed("this")),
            format!("Cookie: __gentle_target={}\r\n", signed("this:x")),
            format!("Cookie: __gentle_target={}\r\n", signed("this:70000")),
            format!("Cookie: __gentle_target={}\r\n", signed(":5173")),
            format!("Cookie: x__gentle_target={}\r\n", this.cookie(KEY)),
            format!(
                "Cookie: __gentle_target={}\r\n",
                signed("ssh://me@box:22:8081")
            ),
            format!("Cookie: __gentle_target={}\r\n", signed("a+b:8081")),
            format!("Cookie: __gentle_target={}\r\n", signed("a%20b:8081")),
            format!("Cookie: __gentle_target={}\r\n", signed("a%0D%0Ab:8081")),
        ] {
            assert_eq!(of(&none), None, "{none}");
        }
    }

    fn gate() -> Gate {
        Gate {
            port: 47473,
            phone: 47472,
            local: true,
            key: KEY.into(),
            machine: web::Seen::default(),
            hub: Hub::following_none(),
            answer_deadline: ANSWER_DEADLINE,
            body_idle: BODY_IDLE,
            device_hub: || Ok(Some(51576)),
        }
    }

    const KEY: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn a_preview_is_opened_only_on_a_path_of_its_own_and_a_port_that_is_one() {
        let gate = gate();
        let opened = |query: &str| {
            open(
                &request(&format!("GET /__gentle/open?{query} HTTP/1.1\r\n\r\n")),
                &gate,
            )
            .map(|(target, path)| (target.named(), path))
            .map_err(|(status, _)| status)
        };
        let open = |query: &str| opened(&format!("{query}&key={KEY}"));
        // Without the key, or with another: not found, whatever else it says.
        for query in [
            "machine=this&port=5173".to_string(),
            format!("machine=this&port=5173&key={}", &KEY[..63]),
            format!("machine=this&port=5173&key={KEY}0"),
            format!("machine=this&port=5173&key={}", KEY.to_ascii_uppercase()),
            "machine=this&port=5173&key=".to_string(),
            "machine=this&port=0".to_string(),
            "port=x".to_string(),
        ] {
            assert_eq!(opened(&query), Err(404), "{query}");
        }
        assert_eq!(
            open("machine=this&port=5173"),
            Ok(("this:5173".into(), "/".into()))
        );
        assert_eq!(
            open("machine=this&port=5173&path=%2Fdocs%2F%3Fa%3D1"),
            Ok(("this:5173".into(), "/docs/?a=1".into()))
        );
        for (query, status) in [
            ("port=5173", 400),
            ("machine=&port=5173", 400),
            ("machine=this", 400),
            ("machine=this&port=x", 400),
            ("machine=this&port=5173&path=docs", 400),
            ("machine=this&port=5173&path=%2F%2Fevil.example", 400),
            ("machine=this&port=5173&path=%2F%5Cevil.example", 400),
            ("machine=this&port=5173&path=%2F%0D%0ASet-Cookie:x", 400),
            ("machine=this&port=0", 403),
            ("machine=this&port=47472", 403),
            ("machine=this&port=47473", 403),
            // Another machine's port 0 neither; its server refuses its own.
            ("machine=box&port=0", 403),
            ("machine=box&port=5173", 404),
            ("machine=box%0D%0ASet-Cookie:x&port=5173", 400),
            ("machine=a+b&port=5173", 400),
            ("machine=%C3%A9&port=5173", 400),
        ] {
            assert_eq!(open(query).map(|_| ()), Err(status), "{query}");
        }
        let long = "m".repeat(MACHINE_ID_LIMIT + 1);
        assert_eq!(
            open(&format!("machine={long}&port=5173")).map(|_| ()),
            Err(400)
        );
    }

    /// Another machine's server refusing its own port is 403, as this
    /// machine's own are, matched by the relay's text; what it says of
    /// itself is said of that machine; the hub's own failures pass as
    /// they are.
    #[test]
    fn another_machines_refusals_are_said_of_that_machine() {
        assert_eq!(
            refusal_there(Failure::Refused(wire::TCP_OWN_PORT.into())),
            (
                403,
                "that port is that machine's server's own (phone access or the preview gateway)"
                    .into()
            )
        );
        assert_eq!(
            refusal_there(Failure::Refused(
                "nothing answers on port 5173 of this machine".into()
            )),
            (502, "nothing answers on port 5173 of that machine".into())
        );
        assert_eq!(
            refusal_there(Failure::Refused("this server is stopping".into())),
            (502, "that machine's server is stopping".into())
        );
        assert_eq!(
            refusal_there(Failure::Unsupported(crate::hub::TOO_OLD.into())),
            (501, crate::hub::TOO_OLD.into())
        );
        assert_eq!(
            refusal_there(Failure::Unknown("there is no machine \"x\"".into())),
            (404, "there is no machine \"x\"".into())
        );
    }

    /// Any machine id the gateway takes comes back from its cookie as it was,
    /// and the cookie never carries a separator, a space nor a line break
    /// into the `Set-Cookie` header.
    #[test]
    fn a_machine_id_survives_its_cookie_and_never_breaks_the_header() {
        let every: String = (0x21u8..=0x7e).map(char::from).collect();
        for (n, machine) in [
            THIS.to_string(),
            "ssh://me@box:2222".into(),
            // What a cookie sets a device apart with.
            "a~b".into(),
            "tailscale://box.tail1.ts.net:47471".into(),
            "a;b,c=d\"e\\f%g:h".into(),
            "%0D%0A".into(),
            "m".repeat(MACHINE_ID_LIMIT),
            every,
        ]
        .into_iter()
        .enumerate()
        {
            assert!(machine_id(&machine), "{machine}");
            let mut target = Target {
                machine: machine.clone(),
                port: 5173,
                device: None,
            };
            // On its device hub, pinned.
            target.device = Some("192.168.1.5:5555".to_string());
            let pinned = target.cookie(KEY);
            let on = format!("GET / HTTP/1.1\r\nCookie: {COOKIE}={pinned}\r\n\r\n");
            assert_eq!(Target::of(&request(&on), KEY), Some(target.clone()), "{n}");
            target.device = None;
            let cookie = target.cookie(KEY);
            let (named, signature) = cookie.rsplit_once(':').unwrap();
            assert_eq!(cookie, signed(named));
            assert!(
                signature.len() == 64
                    && signature
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
                "{cookie}"
            );
            let (value, port) = named.rsplit_once(':').unwrap();
            assert_eq!(port, "5173");
            assert!(
                value
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"-._%".contains(&byte)),
                "{cookie}"
            );
            for (secure, flag) in [(false, ""), (true, "; Secure")] {
                let mut head = Vec::new();
                see_other(&mut head, &target, "/app", KEY, secure).unwrap();
                let head = String::from_utf8(head).unwrap();
                assert_eq!(
                    head,
                    format!(
                        "HTTP/1.1 303 See Other\r\nLocation: /app\r\n\
                         Set-Cookie: {COOKIE}={cookie}; Path=/; HttpOnly; SameSite=Lax\r\n\
                         Set-Cookie: {KEY_COOKIE}={KEY}; Path=/; HttpOnly; SameSite=Lax{flag}\r\n\
                         Cache-Control: no-store\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                );
            }
            let back = Target::of(
                &request(&format!(
                    "GET / HTTP/1.1\r\nCookie: a=1; {COOKIE}={cookie}; b=2\r\n\r\n"
                )),
                KEY,
            );
            assert_eq!(back, Some(target), "{machine}");
        }
        for refused in ["", "a b", "a\tb", "a\r\nb", "\u{e9}"] {
            assert!(!machine_id(refused), "{refused:?}");
        }
        assert!(!machine_id(&"m".repeat(MACHINE_ID_LIMIT + 1)));
    }

    /// A proxied request needs the key in its own cookie, exactly, in any
    /// of its Cookie headers; a cookie merely ending in its name, the key in
    /// another cookie or in the query, never.
    #[test]
    fn only_the_keys_cookie_lets_a_request_through() {
        let gate = gate();
        let keyed = |head: &str| gate.keyed(&request(&format!("GET {head}\r\n\r\n")));
        for good in [
            format!("/ HTTP/1.1\r\nCookie: __gentle_key={KEY}"),
            format!("/ HTTP/1.1\r\nCookie: a=1;  __gentle_key = {KEY} ; b=2"),
            format!("/ HTTP/1.1\r\nCookie: a=1\r\ncookie: __gentle_key={KEY}"),
            // Another one beside it, a page's own say, keeps nothing out.
            format!("/ HTTP/1.1\r\nCookie: __gentle_key=x; __gentle_key={KEY}"),
        ] {
            assert!(keyed(&good), "{good}");
        }
        for bad in [
            "/ HTTP/1.1".to_string(),
            "/ HTTP/1.1\r\nCookie: __gentle_key=".to_string(),
            format!("/ HTTP/1.1\r\nCookie: x__gentle_key={KEY}"),
            format!("/ HTTP/1.1\r\nCookie: __gentle_target={KEY}"),
            format!("/ HTTP/1.1\r\nCookie: __gentle_key={}", &KEY[1..]),
            format!("/?key={KEY} HTTP/1.1\r\nX-Key: {KEY}"),
        ] {
            assert!(!keyed(&bad), "{bad}");
        }
    }

    /// A write to another machine's stream that takes past its deadline cuts
    /// the stream; writes that each end in time never do.
    #[test]
    fn a_write_to_another_machine_past_its_deadline_cuts_the_stream() {
        /// Waits until cut.
        struct Stalled(Arc<AtomicBool>);
        impl Write for Stalled {
            fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
                while !self.0.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(std::io::ErrorKind::BrokenPipe.into())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let cutter = |flag: &Arc<AtomicBool>| -> Cut {
            let flag = flag.clone();
            Arc::new(move || flag.store(true, Ordering::SeqCst))
        };
        let deadline = Duration::from_millis(100);
        let stalled = Arc::new(AtomicBool::new(false));
        let mut timed = Timed::new(
            Box::new(Stalled(stalled.clone())),
            cutter(&stalled),
            deadline,
        )
        .unwrap();
        let began = Instant::now();
        assert_eq!(
            timed.write(b"x").unwrap_err().kind(),
            std::io::ErrorKind::BrokenPipe
        );
        assert!(began.elapsed() >= deadline);

        let kept = Arc::new(AtomicBool::new(false));
        let mut quick = Timed::new(Box::new(Vec::new()), cutter(&kept), deadline).unwrap();
        for _ in 0..4 {
            quick.write_all(b"ok").unwrap();
            std::thread::sleep(deadline / 2);
        }
        drop(quick);
        std::thread::sleep(deadline);
        assert!(!kept.load(Ordering::SeqCst));
    }

    /// A client is watched until its answer is all passed on: leaving
    /// (closing, or saying it sends no more) cuts the preview's end at once,
    /// as does the deadline passing before the answer begins, never after;
    /// what it sent, unread, keeps it there; once it is over nothing is cut;
    /// while its body is being sent it isn't looked at.
    #[test]
    fn a_client_is_watched_until_its_answer_is_passed_on() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        // The client's own end, and the gateway's.
        let pair = || {
            let near = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            let (far, _) = listener.accept().unwrap();
            (near, far)
        };
        let tick = Duration::from_millis(50);
        let watching = |far: TcpStream, sending: bool, deadline: Duration| {
            let watched = Arc::new(Watch::new(far, sending));
            let cuts = Arc::new(AtomicUsize::new(0));
            let (on, counted) = (watched.clone(), cuts.clone());
            let thread = std::thread::spawn(move || {
                let cut = move || {
                    counted.fetch_add(1, Ordering::SeqCst);
                };
                watch(&on, &cut, deadline, tick);
            });
            (watched, cuts, thread)
        };
        let cut =
            |cuts: &AtomicUsize, watched: &Watch| (cuts.load(Ordering::SeqCst), watched.cutoff());
        let long = Duration::from_secs(60);

        // Closed, or no more to send: cut at once.
        for half in [false, true] {
            let (near, far) = pair();
            let (watched, cuts, thread) = watching(far, false, long);
            std::thread::sleep(tick * 3);
            assert_eq!(cut(&cuts, &watched), (0, None));
            let began = Instant::now();
            if half {
                near.shutdown(Shutdown::Write).unwrap();
            } else {
                drop(near);
            }
            thread.join().unwrap();
            assert!(began.elapsed() < Duration::from_secs(5));
            assert_eq!(cut(&cuts, &watched), (1, Some(Cutoff::Left)), "{half}");
        }

        // Past the deadline, though it stays: cut, late; what it sent and
        // nobody read yet keeps it there till then.
        for unread in [&b""[..], b"GET /next HTTP/1.1\r\n\r\n"] {
            let (mut near, far) = pair();
            near.write_all(unread).unwrap();
            let began = Instant::now();
            let (watched, cuts, thread) = watching(far, false, tick * 6);
            thread.join().unwrap();
            assert!(began.elapsed() >= tick * 6);
            assert_eq!(cut(&cuts, &watched), (1, Some(Cutoff::Late)));
        }

        // Answered, past the deadline: not cut while it stays, a body still
        // being sent or not; cut once it leaves.
        for sending in [false, true] {
            let (near, far) = pair();
            let (watched, cuts, thread) = watching(far, sending, tick * 4);
            watched.answered();
            std::thread::sleep(tick * 8);
            watched.sent();
            std::thread::sleep(tick * 8);
            assert_eq!(cut(&cuts, &watched), (0, None), "{sending}");
            drop(near);
            thread.join().unwrap();
            assert_eq!(cut(&cuts, &watched), (1, Some(Cutoff::Left)), "{sending}");
        }

        // Over: never cut, and its connection's read timeout left as it is,
        // so the watch, about to look at it perhaps, ends though the client
        // says nothing.
        let (near, far) = pair();
        let (watched, cuts, thread) = watching(far.try_clone().unwrap(), false, long);
        std::thread::sleep(tick * 3);
        watched.over();
        assert!(far.read_timeout().unwrap().is_some());
        thread.join().unwrap();
        drop(near);
        assert_eq!(cut(&cuts, &watched), (0, None));

        // Its body being sent: not looked at; its leaving seen once sent.
        let (near, far) = pair();
        let (watched, cuts, thread) = watching(far, true, long);
        drop(near);
        std::thread::sleep(tick * 4);
        assert_eq!(cut(&cuts, &watched), (0, None));
        watched.sent();
        thread.join().unwrap();
        assert_eq!(cut(&cuts, &watched), (1, Some(Cutoff::Left)));

        // Its body sent for longer than the deadline: the deadline counted
        // only once it is all sent.
        let (near, far) = pair();
        let (watched, cuts, thread) = watching(far, true, tick * 10);
        std::thread::sleep(tick * 14);
        assert_eq!(cut(&cuts, &watched), (0, None));
        let sent = Instant::now();
        watched.sent();
        std::thread::sleep(tick * 2);
        assert_eq!(cut(&cuts, &watched), (0, None));
        thread.join().unwrap();
        assert!(sent.elapsed() >= tick * 10);
        assert_eq!(cut(&cuts, &watched), (1, Some(Cutoff::Late)));
        drop(near);
    }

    #[test]
    fn a_body_is_framed_by_its_headers_or_refused_when_it_cant_be_told() {
        let framed = |headers: &[(&str, &str)], request: bool| {
            framing(
                headers
                    .iter()
                    .map(|(name, value)| (*name, value.as_bytes())),
                request,
            )
            .ok()
        };
        for (headers, request, answer) in [
            (&[][..], Some(Body::Empty), Some(Body::ToClose)),
            (
                &[("Content-Length", "0")],
                Some(Body::Empty),
                Some(Body::Empty),
            ),
            (
                &[("content-length", "5"), ("Content-Length", "5, 5")],
                Some(Body::Length(5)),
                Some(Body::Length(5)),
            ),
            (
                &[("Transfer-Encoding", "gzip, chunked")],
                Some(Body::Chunked),
                Some(Body::Chunked),
            ),
            (
                &[("Transfer-Encoding", "chunked"), ("Content-Length", "5")],
                None,
                Some(Body::Chunked),
            ),
            (&[("Transfer-Encoding", "gzip")], None, Some(Body::ToClose)),
            (
                &[("Content-Length", "5"), ("Content-Length", "6")],
                None,
                None,
            ),
            (&[("Content-Length", "+5")], None, None),
            (&[("Content-Length", "")], None, None),
        ] {
            assert_eq!(framed(headers, true), request, "{headers:?}");
            assert_eq!(framed(headers, false), answer, "{headers:?}");
        }
    }

    #[test]
    fn a_chunked_body_is_copied_to_its_trailers_and_no_further() {
        let body = b"4;ext=1\r\nWiki\r\nA\r\n0123456789\r\n0\r\nX-T: 1\r\n\r\nGET /next HTTP/1.1";
        let mut incoming = Incoming::new(&body[..], Vec::new());
        let mut copied = Vec::new();
        incoming.copy_body(Body::Chunked, &mut copied).unwrap();
        assert_eq!(copied, &body[..body.len() - b"GET /next HTTP/1.1".len()]);
        assert_eq!(incoming.buffered(), b"GET /next HTTP/1.1");
        // Cut short, not a size, or a chunk's data followed by anything but
        // its line end: an error, not a guess.
        for bad in [
            &b"4\r\nWi"[..],
            b"zz\r\n",
            b"0\r\nX-T: 1\r\n",
            b"4\r\nWikiXY0\r\n\r\n",
            b"4\r\nWiki\rX0\r\n\r\n",
            b"4\r\nWiki0\r\n\r\n",
        ] {
            let mut incoming = Incoming::new(bad, Vec::new());
            assert!(
                incoming.copy_body(Body::Chunked, &mut Vec::new()).is_err(),
                "{bad:?}"
            );
        }
        // Lines ended by a bare LF, as any line here may be.
        let bare = b"4\nWiki\n0\n\nGET";
        let mut incoming = Incoming::new(&bare[..], Vec::new());
        let mut copied = Vec::new();
        incoming.copy_body(Body::Chunked, &mut copied).unwrap();
        assert_eq!(copied, &bare[..bare.len() - 3]);
        // By length, what came with the head first.
        let mut incoming = Incoming::new(&b"lo, and more"[..], b"hel".to_vec());
        let mut copied = Vec::new();
        incoming.copy_body(Body::Length(5), &mut copied).unwrap();
        assert_eq!(copied, b"hello");
    }

    /// A chunked stream that runs on for long keeps only what isn't passed
    /// on yet, also when every read ends within a chunk's size line.
    #[test]
    fn a_long_chunked_stream_is_let_go_as_it_is_passed_on() {
        /// `1\r\na\r\n1`, then `\r\na\r\n1` as many times as it says.
        struct Endless(usize);
        impl Read for Endless {
            fn read(&mut self, to: &mut [u8]) -> std::io::Result<usize> {
                if self.0 == 0 {
                    return Ok(0);
                }
                self.0 -= 1;
                let part = b"\r\na\r\n1";
                to[..part.len()].copy_from_slice(part);
                Ok(part.len())
            }
        }
        let mut incoming = Incoming::new(Endless(100_000), b"1".to_vec());
        let mut copied = Vec::new();
        assert!(incoming.copy_body(Body::Chunked, &mut copied).is_err());
        assert_eq!(copied.len(), 100_000 * 6);
        assert!(
            incoming.buffer.len() < 64,
            "{} bytes kept",
            incoming.buffer.len()
        );
    }

    /// A `Location` on the dev server as this machine reaches it, on its
    /// port (a number, which its scheme's own may leave unsaid), is a path;
    /// its bytes needn't be text.
    #[test]
    fn a_location_on_the_dev_server_is_its_path() {
        for (location, port, path) in [
            (&b"http://localhost/a"[..], 80, Some(&b"/a"[..])),
            (b"http://localhost:/a", 80, Some(b"/a")),
            (b"http://localhost:80", 80, Some(b"/")),
            (b"http://localhost:/a", 5173, None),
            (b"http://localhost:05173/a", 5173, Some(b"/a")),
            (b"http://localhost:+5173/a", 5173, None),
            (b"http://localhost:70709/a", 5173, None),
            (b"https://localhost:5173/a", 5173, Some(b"/a")),
            (b"HTTPS://127.0.0.1/a", 443, Some(b"/a")),
            (b"https://[::1]:", 443, Some(b"/")),
            (b"https://localhost/a", 80, None),
            (b"http://localhost/a", 443, None),
            (b"https://localhost/a", 5173, None),
            (b"ftp://localhost:5173/a", 5173, None),
            (b"http://[::1]:5173/caf\xe9", 5173, Some(b"/caf\xe9")),
            (b"http://localhos\xff:5173/", 5173, None),
            (b"http:/", 5173, None),
            (b"", 5173, None),
        ] {
            assert_eq!(
                path_on(location, port).as_deref(),
                path,
                "{}",
                String::from_utf8_lossy(location)
            );
        }
    }

    /// The 504's deadline in its own unit: "5 minutes" as it ships.
    #[test]
    fn a_deadline_is_said_in_its_own_unit() {
        for (span, said) in [
            (ANSWER_DEADLINE, "5 minutes"),
            (Duration::from_secs(60), "1 minute"),
            (Duration::from_secs(90), "90 seconds"),
            (Duration::from_secs(3), "3 seconds"),
            (Duration::from_secs(1), "1 second"),
            (Duration::from_millis(1500), "1500 milliseconds"),
        ] {
            assert_eq!(said_span(span), said);
        }
    }

    #[test]
    fn an_answer_is_passed_on_closing_its_connection_unless_kept() {
        let relayed = |answer: &[u8], method: &str, upgrade: bool, keep: bool| {
            let request = request(&format!("{method} / HTTP/1.1\r\nHost: x\r\n\r\n"));
            let mut incoming = Incoming::new(answer, Vec::new());
            let mut client = Vec::new();
            let began = std::cell::Cell::new(0);
            let relayed = relay(
                &mut client,
                &mut incoming,
                &request,
                5173,
                upgrade,
                Dress::Picker,
                &On {
                    keep: &|| keep,
                    began: &|| began.set(began.get() + 1),
                    cut: &|| {},
                },
            );
            // Once the final head or 101 came, never for a 1xx alone.
            let untold = Err(Some("a body whose length can't be told".into()));
            assert_eq!(
                began.get(),
                usize::from(relayed.is_ok() || relayed == untold),
                "{relayed:?}"
            );
            (relayed, String::from_utf8(client).unwrap())
        };
        let kept_open = b"HTTP/1.1 200 OK\r\nConnection: keep-alive\r\nKeep-Alive: timeout=5\r\n\
                  Content-Length: 2\r\n\r\nokHTTP/1.1 200 OK\r\n\r\n";
        assert_eq!(
            relayed(kept_open, "GET", false, false),
            (
                Ok(Relayed::Answered(false)),
                "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nCache-Control: no-store\r\nConnection: close\r\n\r\nok".into()
            )
        );
        // Kept: its connection's own headers dropped, no Connection: close,
        // and nothing after its body read.
        assert_eq!(
            relayed(kept_open, "GET", false, true),
            (
                Ok(Relayed::Answered(true)),
                "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nCache-Control: no-store\r\n\r\nok".into()
            )
        );
        assert_eq!(
            relayed(
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n1\r\na\r\n0\r\n\r\n",
                "GET",
                false,
                true
            ),
            (
                Ok(Relayed::Answered(true)),
                "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nCache-Control: no-store\r\n\r\n1\r\na\r\n0\r\n\r\n".into()
            )
        );
        // An end only its close tells, or HTTP/1.0: closed though asked to keep.
        for (answer, passed) in [
            (
                &b"HTTP/1.1 200 OK\r\n\r\nall"[..],
                "HTTP/1.1 200 OK\r\nCache-Control: no-store\r\nConnection: close\r\n\r\nall",
            ),
            (
                b"HTTP/1.0 200 OK\r\nContent-Length: 2\r\n\r\nok",
                "HTTP/1.0 200 OK\r\nContent-Length: 2\r\nCache-Control: no-store\r\nConnection: close\r\n\r\nok",
            ),
        ] {
            assert_eq!(
                relayed(answer, "GET", false, true),
                (Ok(Relayed::Answered(false)), passed.into())
            );
        }
        // Interim answers pass, then the final one; HEAD has no body.
        assert_eq!(
            relayed(
                b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\n",
                "HEAD",
                false,
                false
            ),
            (
                Ok(Relayed::Answered(false)),
                "HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: 9\r\n\
                 Cache-Control: no-store\r\nConnection: close\r\n\r\n"
                    .into()
            )
        );
        // After an interim answer, why the final one never came is still
        // told: nothing of it was passed on.
        for (after, why) in [
            (
                &b""[..],
                "the dev server closed the connection without answering",
            ),
            (b"SSH-2.0\r\n\r\n", "the dev server did not answer in HTTP"),
            (
                b"HTTP/1.1 101 Switching Protocols\r\n\r\n",
                "the dev server switched protocols unasked",
            ),
            (
                b"HTTP/1.1 200 OK\r\nContent-Length: x\r\n\r\n",
                "a body whose length can't be told",
            ),
        ] {
            let interim = "HTTP/1.1 103 Early Hints\r\nLink: </a.css>\r\n\r\n";
            assert_eq!(
                relayed(&[interim.as_bytes(), after].concat(), "GET", false, false),
                (Err(Some(why.into())), interim.into())
            );
        }
        // 101 only to an upgrade, as it came.
        let switched = b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\n\r\nhi";
        assert_eq!(
            relayed(switched, "GET", true, false),
            (
                Ok(Relayed::Upgraded),
                String::from_utf8(switched.to_vec()).unwrap()
            )
        );
        assert!(matches!(
            relayed(switched, "GET", false, false),
            (Err(Some(_)), _)
        ));
        // Not HTTP, or nothing: why, with nothing passed on.
        assert!(matches!(
            relayed(b"SSH-2.0\r\n\r\n", "GET", false, false),
            (Err(Some(_)), s) if s.is_empty()
        ));
        assert!(matches!(relayed(b"", "GET", false, false), (Err(Some(_)), s) if s.is_empty()));
    }

    #[test]
    fn the_picker_goes_after_head_else_before_its_end_else_first() {
        let picked =
            |page: &str| String::from_utf8(with_tag(page.as_bytes(), PICKER_TAG).unwrap()).unwrap();
        let tag = std::str::from_utf8(PICKER_TAG).unwrap();
        for (page, at) in [
            (
                "<html><head><title>x</title></head>",
                "<html><head>|<title>x</title></head>",
            ),
            (
                "<HTML><Head\n lang=en>t</head>",
                "<HTML><Head\n lang=en>|t</head>",
            ),
            ("<header><head/>x", "<header><head/>|x"),
            (
                "<html><header>a</header></head>",
                "<html><header>a</header>|</head>",
            ),
            (
                "<html><title>t</title></HEAD >",
                "<html><title>t</title>|</HEAD >",
            ),
            ("<p>no head</p>", "|<p>no head</p>"),
            (
                "\u{feff}\n<!DOCTYPE html><p>x",
                "\u{feff}\n<!DOCTYPE html>|<p>x",
            ),
            ("<header>x</header>", "|<header>x</header>"),
            ("", "|"),
            ("<head", "|<head"),
        ] {
            assert_eq!(picked(page), at.replacen('|', tag, 1), "{page:?}");
        }
    }

    /// What [`relay`] passes on of `answer` to a page load, as text.
    fn paged(answer: &[u8]) -> String {
        let mut incoming = Incoming::new(answer, Vec::new());
        let mut client = Vec::new();
        let relayed = relay(
            &mut client,
            &mut incoming,
            &request("GET / HTTP/1.1\r\nSec-Fetch-Dest: document\r\n\r\n"),
            5173,
            false,
            Dress::Picker,
            &On {
                keep: &|| false,
                began: &|| {},
                cut: &|| {},
            },
        );
        assert_eq!(relayed, Ok(Relayed::Answered(false)));
        String::from_utf8_lossy(&client).into_owned()
    }

    /// The page `body` as a dev server answers it, by its length, of
    /// Content-Type `kind`.
    fn page_of(kind: &str, body: &[u8]) -> Vec<u8> {
        let mut answer = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\r\n",
            body.len()
        )
        .into_bytes();
        answer.extend_from_slice(body);
        answer
    }

    /// A `<head>` in a comment, a script, a title or an attribute is none:
    /// the picker goes in the page's own, past what comes before it.
    #[test]
    fn the_picker_goes_in_the_page_s_own_head() {
        let tag = std::str::from_utf8(PICKER_TAG).unwrap();
        for page in [
            "<!-- <head> --><html><head>|<title>x</title></head>",
            "<!doctype html><!--><html data-x='<head>'><head class=\">\">|</head>",
            "<html title=\"</head>\"><head>|<script>'</head><head>'</script></head>",
            "<script>\"<head>\"</script><head>|</head>",
            "<title><head></title><style><head></STYLE ><head>|</head>",
            "<textarea></head></textarea>|</head>",
            "<!-- a page --><!doctype html>|<p>no head",
            "<? x ><head>|</head>",
            "a < b <head>|</head>",
        ] {
            let passed = paged(&page_of("text/html", page.replacen('|', "", 1).as_bytes()));
            let body = passed.split_once("\r\n\r\n").unwrap().1;
            assert_eq!(body, page.replacen('|', tag, 1), "{page}");
        }
    }

    /// A page that sets a Content Security Policy in its head by a `<meta>`,
    /// which binds only what comes after it, passes as it came: the picker
    /// neither gets past the policy nor loads in spite of it. A `<meta>`
    /// that sets none, or isn't one, is no matter.
    #[test]
    fn a_page_with_a_policy_of_its_own_gets_no_picker() {
        for meta in [
            "<meta http-equiv=\"Content-Security-Policy\" content=\"script-src 'none'\">",
            "<META content='x' HTTP-EQUIV = content-security-policy />",
            "<title>t</title><script>1</script><meta http-equiv='content-security-policy'>",
            "<meta http-equiv=\"Content&#45;Security-Policy\" content=\"\">",
        ] {
            for page in [
                format!("<html><head>{meta}</head><body>"),
                format!("<!doctype html>{meta}<p>x"),
                format!("<head></head>{meta}<body>"),
            ] {
                let passed = paged(&page_of("text/html", page.as_bytes()));
                let (head, body) = passed.split_once("\r\n\r\n").unwrap();
                assert_eq!(body, page);
                assert!(
                    head.contains(&format!("\r\nContent-Length: {}\r\n", page.len())),
                    "{head}"
                );
            }
        }
        // Chunked, its framing as it came too.
        let chunks =
            "32\r\n<head><meta http-equiv=content-security-policy></h\r\n4\r\nead>\r\n0\r\n\r\n";
        let passed = paged(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nTransfer-Encoding: chunked\r\n\r\n{chunks}"
            )
            .as_bytes(),
        );
        assert!(passed.ends_with(&format!("\r\n\r\n{chunks}")), "{passed}");
        for page in [
            "<head><meta http-equiv=refresh content=5><meta name=content-security-policy></head>",
            "<head><!-- <meta http-equiv=content-security-policy> --></head>",
            "<head><script>'<meta http-equiv=content-security-policy>'</script></head>",
            "<head></head><body><meta http-equiv=content-security-policy>",
        ] {
            let passed = paged(&page_of("text/html", page.as_bytes()));
            assert!(passed.contains("/__gentle/picker.js"), "{page}");
        }
    }

    /// What a `<template>` or `<noscript>` before the page's body holds, or
    /// a script that opens a comment, doesn't end where the scan would say:
    /// a policy that may be the page's there or after it leaves the page as
    /// it came, however it is written. Anything else there is no matter, nor
    /// is a policy past a body that is the page's for sure.
    #[test]
    fn a_page_whose_policy_can_t_be_placed_gets_no_picker() {
        let meta = "<meta http-equiv=\"Content-Security-Policy\" content=\"script-src 'none'\">";
        let pages = [
            "<head><template><body></template>|</head><body>",
            "<head><TEMPLATE id=t></body></template>|</head><body>",
            "<template><p></template><head>|</head><body>",
            "<head><template>|</template></head><body>",
            "<head><template><svg><style></template>|</style></head><body>",
            "<head><template><script></template>|</head><body>",
            "<head><template><p title=\"</template>|</head><body>",
            "<head><noscript><body></noscript>|</head><body>",
            "<head><noscript>|</noscript></head><body>",
            "<head><script><!--<script></script><body>--></script>|</head><body>",
        ];
        let written = [
            meta,
            "<META content=x HTTP-EQUIV = ' content-security-policy'>",
            "<meta http-equiv=content&#45;security-policy>",
            "<meta http-equiv=&#0000000000000000000000000000000000000067;ontent-security-policy>",
        ];
        for page in pages {
            for policy in written {
                let page = page.replacen('|', policy, 1);
                let passed = paged(&page_of("text/html", page.as_bytes()));
                assert_eq!(
                    passed,
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\n\
                         Cache-Control: no-store\r\nConnection: close\r\n\r\n{page}",
                        page.len()
                    )
                );
            }
        }
        let tag = std::str::from_utf8(PICKER_TAG).unwrap();
        for page in [
            "<head>|<template><body></template><meta http-equiv=refresh content='5;url=/?a&b'></head>",
            "<head>|<noscript><meta http-equiv=\"refresh\" content=0></noscript></head><body>",
            "<head>|<template></template>http-equiv=x content-security-policy</head>",
            "<head>|<script><!-- x --></script></head><body>",
            &format!("<head>|</head><body><template><body></template>{meta}"),
            &format!("<head>|</head><body><noscript></noscript>{meta}"),
        ] {
            let passed = paged(&page_of("text/html", page.replacen('|', "", 1).as_bytes()));
            let body = passed.split_once("\r\n\r\n").unwrap().1;
            assert_eq!(body, page.replacen('|', tag, 1), "{page}");
        }
    }

    /// However a page is made, it is read about once: one that made the
    /// scan start over at each tag would take hours here.
    #[test]
    fn a_page_is_scanned_in_one_pass() {
        let began = Instant::now();
        for piece in [
            "<",
            "<!--",
            "<!-->",
            "<a ",
            "<a b=\"",
            "<meta http-equiv=",
            "<script>",
            "<script><!--</script>",
            "</script",
            "<template>",
            "http-equiv",
            "http-equiv=",
            "http-equiv =\"",
            " ",
        ] {
            for before in ["", "<template>", "<script>", "<template>http-equiv="] {
                let page = format!("{before}{}", piece.repeat(1024 * 1024 / piece.len()));
                let _ = std::hint::black_box(with_tag(page.as_bytes(), PICKER_TAG));
            }
        }
        assert!(began.elapsed() < Duration::from_secs(300));
    }

    /// The picker is ASCII text: a page in an encoding that isn't ASCII's
    /// (UTF-16), or compressed on its way (`Transfer-Encoding: gzip,
    /// chunked`), passes byte for byte as it came.
    #[test]
    fn only_a_page_in_ascii_s_own_bytes_gets_the_picker() {
        let page = b"<html><head></head>";
        for kind in [
            "text/html",
            "text/html;",
            "text/html; charset=UTF-8",
            "Text/HTML ; Charset = \"utf-8\"",
            "text/html; charset=ISO-8859-1",
            "text/html;charset=windows-1252",
            "text/html;charset=us-ascii; x=y",
            "text/html;charset=Shift_JIS",
        ] {
            let passed = paged(&page_of(kind, page));
            assert!(passed.contains("/__gentle/picker.js"), "{kind}");
        }
        for kind in [
            "text/html; charset=UTF-16LE",
            "text/html;charset='utf-16'",
            "text/html; x=y; charset=\"UTF-32\"",
            "text/html; charset=iso-2022-jp",
            "text/html; charset=utf-7",
            "text/html; charset=nobody-knows",
        ] {
            let passed = paged(&page_of(kind, page));
            assert!(passed.ends_with("\r\n\r\n<html><head></head>"), "{kind}");
        }
        for wide in [&b"\xff\xfe<\0h\0t\0"[..], b"\xfe\xff\0<\0h"] {
            let answer = page_of("text/html", wide);
            let passed = paged(&answer);
            let body = String::from_utf8_lossy(wide).into_owned();
            assert!(passed.ends_with(&format!("\r\n\r\n{body}")), "{passed}");
        }
        for codings in [
            "Transfer-Encoding: gzip, chunked\r\n",
            "Transfer-Encoding: gzip\r\nTransfer-Encoding: chunked\r\n",
            "Transfer-Encoding: gzip\r\n",
        ] {
            let answer = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n{codings}\r\n6\r\n<head>\r\n0\r\n\r\n"
            );
            let passed = paged(answer.as_bytes());
            assert!(!passed.contains("picker"), "{codings}: {passed}");
            assert!(passed.contains(codings), "{codings}: {passed}");
            assert!(
                passed.ends_with("\r\n\r\n6\r\n<head>\r\n0\r\n\r\n"),
                "{passed}"
            );
        }
    }

    /// A page whose client can't be written to any more is given up at once:
    /// its dev server's connection is cut, though it stays open and quiet.
    #[test]
    fn a_page_its_client_stopped_taking_is_given_up() {
        /// A client that takes nothing.
        struct Gone;
        impl Write for Gone {
            fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
                Err(std::io::ErrorKind::BrokenPipe.into())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let mut dev = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (stream, _) = listener.accept().unwrap();
        dev.write_all(
            b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 50\r\n\r\n<head>",
        )
        .unwrap();
        let (done, ended) = mpsc::channel();
        std::thread::spawn(move || {
            let cutter = stream.try_clone().unwrap();
            let relayed = relay(
                &mut Gone,
                &mut Incoming::new(stream, Vec::new()),
                &request("GET / HTTP/1.1\r\nSec-Fetch-Dest: document\r\n\r\n"),
                5173,
                false,
                Dress::Picker,
                &On {
                    keep: &|| false,
                    began: &|| {},
                    cut: &|| {
                        let _ = cutter.shutdown(Shutdown::Both);
                    },
                },
            );
            let _ = done.send(relayed);
        });
        // Past PAGE_WAIT, when what came is passed on, and some slack.
        assert_eq!(
            ended.recv_timeout(PAGE_WAIT + Duration::from_secs(10)),
            Ok(Err(None))
        );
        drop(dev);
    }

    /// The device a hub is opened on here.
    const PINNED: &str = "72136A55-52B0-4F09-816E-5F8C6B19C9BA";

    /// What [`relay`] passes on of the device hub's `answer`, to be pinned
    /// to [`PINNED`]: how it ended, and what the client got.
    fn pinned_page(
        stream: impl Read + Send,
        cut: &dyn Fn(),
    ) -> (Result<Relayed, Option<String>>, String) {
        let mut client = Vec::new();
        let relayed = relay(
            &mut client,
            &mut Incoming::new(stream, Vec::new()),
            // No page load by its headers: pinned all the same.
            &request("GET / HTTP/1.1\r\nSec-Fetch-Dest: object\r\n\r\n"),
            51576,
            false,
            Dress::Pinned(PINNED),
            &On {
                keep: &|| false,
                began: &|| {},
                cut,
            },
        );
        (relayed, String::from_utf8_lossy(&client).into_owned())
    }

    /// The device hub's page goes out with its pin or not at all: one the
    /// pin can't go in (an encoding or a coding that isn't plain ASCII, a
    /// policy of its own, not a page) is refused with nothing passed on.
    #[test]
    fn a_device_hub_s_page_is_pinned_or_refused() {
        let pin =
            format!("<script>window.__EXPO_DEVICE_HUB_SINGLE_DEVICE__=\"{PINNED}\";</script>");
        let (relayed, passed) = pinned_page(&page_of("text/html", b"<head></head>")[..], &|| {});
        assert_eq!(relayed, Ok(Relayed::Answered(false)));
        assert!(
            passed.ends_with(&format!("\r\n\r\n<head>{pin}</head>")),
            "{passed}"
        );
        let refused = format!("the page could not be pinned to device {PINNED}");
        for answer in [
            page_of("text/html; charset=utf-16", b"<head></head>"),
            page_of("text/html", b"\xff\xfe<\0h\0"),
            page_of("text/html", b"<head><meta http-equiv=content-security-policy></head>"),
            page_of("application/json", b"{}"),
            b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nTransfer-Encoding: gzip, chunked\r\n\r\n\
              6\r\n<head>\r\n0\r\n\r\n"
                .to_vec(),
            b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 50\r\n\r\n<head>"
                .to_vec(),
            b"HTTP/1.1 204 No Content\r\n\r\n".to_vec(),
            // Unasked for: what the browser stored may be another preview's.
            b"HTTP/1.1 304 Not Modified\r\n\r\n".to_vec(),
        ] {
            let (relayed, passed) = pinned_page(&answer[..], &|| {});
            assert_eq!(relayed, Err(Some(refused.clone())));
            assert_eq!(passed, "");
        }
    }

    /// A dev server's end of a connection, sending what is `sent` to it.
    fn dev_connection(sent: &'static [u8]) -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let dev = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (stream, _) = listener.accept().unwrap();
        let mut to = dev.try_clone().unwrap();
        std::thread::spawn(move || to.write_all(sent));
        (dev, stream)
    }

    /// One too long to hold is refused at once, though the hub says no more
    /// and keeps its connection open: that is cut.
    #[test]
    fn a_device_hub_s_page_too_long_to_pin_is_refused_at_once() {
        let mut long = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\n\r\n",
            PAGE_LIMIT + 2
        )
        .into_bytes();
        long.resize(long.len() + PAGE_LIMIT + 1, b'a');
        let (dev, stream) = dev_connection(long.leak());
        let (done, ended) = mpsc::channel();
        std::thread::spawn(move || {
            let cutter = stream.try_clone().unwrap();
            let _ = done.send(pinned_page(stream, &|| {
                let _ = cutter.shutdown(Shutdown::Both);
            }));
        });
        let (relayed, passed) = ended
            .recv_timeout(Duration::from_secs(20))
            .expect("refused at once");
        assert_eq!(
            relayed,
            Err(Some(format!(
                "the page could not be pinned to device {PINNED}"
            )))
        );
        assert_eq!(passed, "");
        drop(dev);
    }

    /// One that comes slowly is held till it is whole, past the time a page
    /// waits for the picker, since its pin must go in.
    #[test]
    fn a_device_hub_s_slow_page_is_held_till_it_can_be_pinned() {
        let (mut dev, stream) = dev_connection(
            b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 13\r\n\r\n<head>",
        );
        let slow = std::thread::spawn(move || {
            std::thread::sleep(PAGE_WAIT + Duration::from_secs(1));
            dev.write_all(b"</head>").unwrap();
        });
        let (relayed, passed) = pinned_page(stream, &|| {});
        slow.join().unwrap();
        assert_eq!(relayed, Ok(Relayed::Answered(false)));
        assert!(passed.contains("<head><script>window."), "{passed}");
    }

    /// Of all the device hub serves, only watching and touching the one
    /// device it is opened on gets through: its page and what that is made
    /// of, that device's state, video and touches, and the list its page
    /// draws. Whatever starts, stops, makes or erases a device, or manages
    /// one, is refused; so is another device, however it is named.
    #[test]
    fn the_device_hub_only_shows_and_touches_its_device() {
        const ANDROID: &str = "192.168.1.5:5555";
        // One that isn't a request at all is refused before.
        let asked = |device: &str, head: &str| {
            let head = format!("{head}\r\n\r\n");
            let (_, request) = web::parse_head(head.as_bytes()).ok()??;
            hub_ask(&request, device)
        };
        let get = |target: &str| format!("GET {target} HTTP/1.1");
        let socket = |target: &str| {
            format!("GET {target} HTTP/1.1\r\nUpgrade: websocket\r\nConnection: Upgrade")
        };
        let lower = PINNED.to_ascii_lowercase();
        for (device, head, ask) in [
            (PINNED, get("/"), HubAsk::Page),
            (
                PINNED,
                get(&format!("/?{DEVICE_PARAM}={PINNED}")),
                HubAsk::Page,
            ),
            (PINNED, get("/index.html"), HubAsk::Page),
            (PINNED, get("/favicon.ico"), HubAsk::Read),
            (
                PINNED,
                get("/_expo/static/js/web/index-e1fd00.js"),
                HubAsk::Read,
            ),
            (
                PINNED,
                get("/assets/assets/device-frames/pixel_9_obsidian.b1a3.png"),
                HubAsk::Read,
            ),
            (
                PINNED,
                get(&format!("/vendor/serve-sim/api?device={PINNED}")),
                HubAsk::Read,
            ),
            (
                PINNED,
                get(&format!(
                    "/vendor/serve-sim/helper/{PINNED}/stream.mjpeg?t=1"
                )),
                HubAsk::Read,
            ),
            (
                PINNED,
                get(&format!("/vendor/serve-sim/helper/{lower}/stream.avcc")),
                HubAsk::Read,
            ),
            (
                PINNED,
                get(&format!(
                    "/vendor/serve-sim/helper/{PINNED}/panel/3/stream.avcc"
                )),
                HubAsk::Read,
            ),
            (
                PINNED,
                socket(&format!("/vendor/serve-sim/helper/ws?device={PINNED}")),
                HubAsk::Socket,
            ),
            (PINNED, socket("/api/devices/ws"), HubAsk::Socket),
            (
                PINNED,
                "POST /vendor/serve-sim/grid/api/start HTTP/1.1".into(),
                HubAsk::Start,
            ),
            (
                ANDROID,
                get("/vendor/serve-emu/api?device=192.168.1.5%3A5555"),
                HubAsk::Read,
            ),
            (
                ANDROID,
                socket("/vendor/serve-emu/ws?frame-meta=1&device=192.168.1.5%3A5555"),
                HubAsk::Socket,
            ),
        ] {
            assert_eq!(asked(device, &head), Some(ask), "{head}");
        }
        let other = "F0641277-D996-439D-9639-5E68C8634C01";
        let post = |target: &str| format!("POST {target} HTTP/1.1");
        for head in [
            // Managing devices, and the hub.
            post("/api/devices/boot"),
            post("/api/devices/shutdown"),
            post("/api/devices/remove"),
            post("/api/devices/create"),
            get("/api/new-device-options"),
            get("/api/devices"),
            post("/_eas/android-recording/stop"),
            post("/vendor/serve-sim/grid/api/shutdown"),
            get("/vendor/serve-sim/grid/api"),
            post(&format!("/vendor/serve-emu/api/avds/start?device={PINNED}")),
            post("/vendor/serve-emu/api/avds/stop"),
            post("/vendor/serve-emu/api/devices/select"),
            post(&format!(
                "/vendor/serve-emu/api/apps/install?device={PINNED}"
            )),
            post(&format!(
                "/vendor/serve-emu/api/files/import?device={PINNED}"
            )),
            post(&format!("/vendor/serve-emu/api/apps/clear?device={PINNED}")),
            get(&format!("/vendor/serve-emu/api/logcat?device={PINNED}")),
            // The channel for actions on the simulator and this machine's
            // files, and the rest of what shows a simulator.
            socket("/vendor/serve-sim/exec-ws"),
            socket("/api/argent-interactions/ws"),
            get("/vendor/serve-sim/"),
            get(&format!("/vendor/serve-sim/devtools?device={PINNED}")),
            socket("/vendor/serve-sim/devtools/page/1"),
            post(&format!("/vendor/serve-sim/api/screenshot?device={PINNED}")),
            post(&format!("/vendor/serve-sim/api/pasteboard?device={PINNED}")),
            format!("PATCH /vendor/serve-sim/helper/{PINNED}/stream-settings HTTP/1.1"),
            get(&format!(
                "/vendor/serve-sim/helper/{PINNED}/recording/video"
            )),
            post(&format!("/vendor/serve-sim/helper/{PINNED}/webrtc/offer")),
            // Another device, or none, where one must be named.
            get(&format!("/?{DEVICE_PARAM}={other}")),
            get(&format!("/vendor/serve-sim/api?device={other}")),
            get("/vendor/serve-sim/api"),
            get("/vendor/serve-emu/api"),
            get(&format!("/vendor/serve-sim/helper/{other}/stream.mjpeg")),
            get(&format!(
                "/vendor/serve-sim/helper/{PINNED}/stream.mjpeg?device={other}"
            )),
            get("/vendor/serve-sim/helper/stream.mjpeg"),
            socket("/vendor/serve-sim/helper/ws"),
            socket(&format!("/vendor/serve-sim/helper/ws?device={other}")),
            socket(&format!("/vendor/serve-sim/helper/{PINNED}/ws")),
            socket(&format!(
                "/vendor/serve-sim/helper/ws?device={PINNED}&device={other}"
            )),
            socket(&format!(
                "/vendor/serve-sim/helper/ws?device={PINNED}&devic%65={other}"
            )),
            socket(&format!(
                "/vendor/serve-sim/helper/ws?device={PINNED}&device={PINNED}"
            )),
            socket("/vendor/serve-emu/ws"),
            post(&format!("/vendor/serve-sim/grid/api/start?device={PINNED}")),
            // Written so the hub might read another path.
            get("//evil/api/devices"),
            get("/assets/../api/devices"),
            get("/assets/%2e%2e/api/devices"),
            get("/assets/./x"),
            get("/api%2Fdevices"),
            get("/_expo/static/..\\x"),
            get(&format!("/vendor/serve-sim/api?x=1#&device={PINNED}")),
            // Other ways to ask for what is let through.
            socket("/"),
            get(&format!("/vendor/serve-emu/ws?device={PINNED}")),
            "GET / HTTP/1.1\r\nUpgrade: websocket".into(),
            "GET /api/devices/ws HTTP/1.1\r\nUpgrade: h2c\r\nConnection: Upgrade".into(),
            "HEAD / HTTP/1.1".into(),
            "OPTIONS / HTTP/1.1".into(),
            "DELETE /favicon.ico HTTP/1.1".into(),
        ] {
            assert_eq!(asked(PINNED, &head), None, "{head}");
        }
    }

    /// The device hub, by the port this machine knows it on, is opened only
    /// on one device, and that device only there; a simulator is only shown
    /// started, never started to be shown.
    #[test]
    fn the_device_hub_opens_only_on_a_device() {
        let gate = gate();
        let open = |query: &str| {
            let head = format!("GET /__gentle/open?{query}&key={KEY} HTTP/1.1\r\n\r\n");
            open(&request(&head), &gate)
        };
        let path = format!("path=%2F%3F{DEVICE_PARAM}%3D{PINNED}");
        let (target, _) = open(&format!("machine=this&port=51576&{path}")).unwrap();
        assert_eq!(target.named(), format!("this:51576~{PINNED}"));
        assert_eq!(
            Target::of(
                &request(&format!(
                    "GET / HTTP/1.1\r\nCookie: {COOKIE}={}\r\n\r\n",
                    target.cookie(KEY)
                )),
                KEY
            ),
            Some(target.clone())
        );
        for (query, status) in [
            ("machine=this&port=51576".to_string(), 403),
            (
                "machine=this&port=51576&path=%2Fapi%2Fdevices".to_string(),
                403,
            ),
            (format!("machine=this&port=5173&{path}"), 403),
            (format!("machine=this&port=47473&{path}"), 403),
            (
                format!("machine=this&port=51576&path=%2F%3F{DEVICE_PARAM}%3Da%2522b"),
                400,
            ),
            (
                format!("machine=this&port=51576&path=%2F%3F{DEVICE_PARAM}%3D"),
                400,
            ),
        ] {
            assert_eq!(
                open(&query).map_err(|(status, _)| status),
                Err(status),
                "{query}"
            );
        }

        // Where the hub's port can't be told, nothing opens: it may be it.
        let mut blind = super::tests::gate();
        blind.device_hub = || Err("hub.json: denied".into());
        for query in [
            "machine=this&port=5173".to_string(),
            format!("machine=this&port=51576&{path}"),
        ] {
            let head = format!("GET /__gentle/open?{query}&key={KEY} HTTP/1.1\r\n\r\n");
            assert_eq!(
                super::open(&request(&head), &blind).err(),
                Some((502, "hub.json: denied".into())),
                "{query}"
            );
        }

        let on = |port, device: Option<&str>| Target {
            machine: "this".into(),
            port,
            device: device.map(str::to_string),
        };
        let asks = |target: &Target, head: &str, body| {
            asks(target, &request(&format!("{head}\r\n\r\n")), body)
                .map(|(ask, _)| ask)
                .map_err(|(status, _)| status)
        };
        let start = "POST /vendor/serve-sim/grid/api/start HTTP/1.1";
        assert_eq!(
            asks(&target, start, Body::Length(9)),
            Ok(Some(HubAsk::Start))
        );
        assert_eq!(
            asks(&target, "GET / HTTP/1.1", Body::Empty),
            Ok(Some(HubAsk::Page))
        );
        // A body where none is asked for.
        assert_eq!(asks(&target, "GET / HTTP/1.1", Body::Length(1)), Err(403));
        // Anything else is asked as before.
        assert_eq!(
            asks(&on(5173, None), "DELETE /x HTTP/1.1", Body::Length(1)),
            Ok(None)
        );
    }

    #[test]
    fn a_chunked_page_is_read_without_its_framing() {
        assert_eq!(
            dechunk(b"4;x=1\r\nWiki\r\nA\r\n0123456789\r\n0\r\nX-T: 1\r\n\r\n").as_deref(),
            Some(&b"Wiki0123456789"[..])
        );
        assert_eq!(dechunk(b"0\r\n\r\n").as_deref(), Some(&b""[..]));
        // A bare LF ends a line as CRLF does.
        assert_eq!(
            dechunk(b"4\nWiki\n1\r\n!\n0\n\n").as_deref(),
            Some(&b"Wiki!"[..])
        );
        // A chunk's data followed by anything but its line end: none.
        for bad in [
            &b"4\r\nWi"[..],
            b"zz\r\n",
            b"",
            b"4\r\nWikiXY0\r\n\r\n",
            b"4\r\nWiki\rX0\r\n\r\n",
            b"4\r\nWiki0\r\n\r\n",
        ] {
            assert_eq!(dechunk(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn only_a_page_the_browser_loads_is_asked_for_in_plain_bytes() {
        let loads = |head: &str| loads_page(&request(&format!("{head}\r\n\r\n")));
        for page in [
            "GET / HTTP/1.1\r\nSec-Fetch-Dest: document",
            "GET / HTTP/1.1\r\nsec-fetch-dest: IFRAME",
            "POST / HTTP/1.1\r\nSec-Fetch-Dest: frame",
            "GET / HTTP/1.1\r\nAccept: application/xhtml+xml, Text/HTML;q=0.9",
        ] {
            assert!(loads(page), "{page}");
        }
        for not in [
            "GET / HTTP/1.1\r\nSec-Fetch-Dest: empty\r\nAccept: text/html",
            "GET / HTTP/1.1\r\nSec-Fetch-Dest: script",
            "GET / HTTP/1.1\r\nAccept: */*",
            "GET / HTTP/1.1",
            "POST / HTTP/1.1\r\nAccept: text/html",
            "HEAD / HTTP/1.1\r\nSec-Fetch-Dest: document",
            "GET / HTTP/1.1\r\nSec-Fetch-Dest: document\r\nUpgrade: websocket\r\nConnection: Upgrade",
        ] {
            assert!(!loads(not), "{not}");
        }
        let page = request(
            "GET / HTTP/1.1\r\nHost: x\r\nAccept-Encoding: gzip, br\r\nIf-None-Match: \"a\"\r\n\
             If-Modified-Since: Thu, 01 Jan 2026 00:00:00 GMT\r\nX-Forwarded-Proto: https\r\n\
             Sec-Fetch-Dest: document\r\n\r\n",
        );
        assert_eq!(
            forward_head(&page, 5173, loads_page(&page)),
            "GET / HTTP/1.1\r\nHost: localhost:5173\r\nSec-Fetch-Dest: document\r\n\
             Accept-Encoding: identity\r\nConnection: close\r\n\r\n"
        );
    }

    #[test]
    fn a_page_is_passed_on_with_the_picker_and_anything_else_as_it_came() {
        let page = "GET / HTTP/1.1\r\nSec-Fetch-Dest: document\r\n\r\n";
        let relayed = |head: &str, answer: &[u8]| {
            let mut incoming = Incoming::new(answer, Vec::new());
            let mut client = Vec::new();
            let began = std::cell::Cell::new(0);
            let relayed = relay(
                &mut client,
                &mut incoming,
                &request(head),
                5173,
                false,
                Dress::Picker,
                &On {
                    keep: &|| false,
                    began: &|| began.set(began.get() + 1),
                    cut: &|| {},
                },
            );
            // Once its final head came, whether its page came whole or not.
            let begun = !matches!(relayed, Err(Some(_)));
            assert_eq!(began.get(), usize::from(begun), "{relayed:?}");
            (relayed, String::from_utf8_lossy(&client).into_owned())
        };
        let tag = std::str::from_utf8(PICKER_TAG).unwrap();
        let html = |status: &str, more: &str| {
            format!(
                "HTTP/1.1 {status}\r\nContent-Type: text/html\r\n{more}Content-Length: 13\r\n\r\n<head></head>"
            )
        };
        assert_eq!(
            relayed(page, html("200 OK", "").as_bytes()),
            (
                Ok(Relayed::Answered(false)),
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nCache-Control: no-store\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n<head>{tag}</head>",
                    13 + tag.len()
                )
            )
        );
        for (status, more) in [
            ("200 OK", "Content-Encoding: br\r\n"),
            ("200 OK", "Content-Type: text/plain\r\n"),
            ("206 Partial Content", ""),
            ("500 Oops", ""),
        ] {
            let answer = html(status, more);
            let (relayed, passed) = relayed(page, answer.as_bytes());
            assert_eq!(relayed, Ok(Relayed::Answered(false)));
            assert_eq!(
                passed,
                answer.replacen(
                    "\r\n\r\n",
                    "\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
                    1
                ),
                "{status} {more}"
            );
        }
        // After an interim answer too; and why nothing came after one.
        let interim = "HTTP/1.1 103 Early Hints\r\nLink: </a.css>\r\n\r\n";
        let (after, passed) = relayed(page, format!("{interim}{}", html("200 OK", "")).as_bytes());
        assert_eq!(after, Ok(Relayed::Answered(false)));
        assert!(passed.starts_with(&format!("{interim}HTTP/1.1 200 OK\r\n")));
        assert!(passed.contains(tag), "{passed}");
        assert_eq!(
            relayed(page, interim.as_bytes()),
            (
                Err(Some(
                    "the dev server closed the connection without answering".into()
                )),
                interim.into()
            )
        );
        // Cut short: what came, as it came.
        let (relayed, passed) = relayed(
            page,
            b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 50\r\n\r\n<head>",
        );
        assert_eq!(relayed, Err(None));
        assert_eq!(
            passed,
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 50\r\n\
             Cache-Control: no-store\r\nConnection: close\r\n\r\n<head>"
        );
    }

    #[test]
    fn only_the_gateways_own_pages_name_their_origin() {
        let origin =
            |headers: &str| same_origin(&request(&format!("GET / HTTP/1.1\r\n{headers}\r\n")));
        assert!(origin("Host: box.ts.net\r\n").is_ok());
        assert!(origin("Host: 127.0.0.1:47473\r\nOrigin: http://127.0.0.1:47473\r\n").is_ok());
        assert!(
            origin("Host: Box.ts.net:8443\r\nX-Forwarded-Proto: HTTPS\r\nOrigin: https://box.ts.net:8443\r\n")
                .is_ok()
        );
        for refused in [
            "Host: box.ts.net:8443\r\nOrigin: https://box.ts.net:8443\r\n",
            "Host: box.ts.net\r\nOrigin: https://other.ts.net\r\n",
            "Host: box.ts.net\r\nOrigin: null\r\n",
            "Origin: http://\r\n",
        ] {
            assert!(origin(refused).is_err(), "{refused}");
        }
    }
}
