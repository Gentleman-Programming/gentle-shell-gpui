//! Previews: what a project serves on this machine, or on another of the
//! host's list ([`Machines`]), a dev server and its HMR WebSocket, for the
//! phone, over plain HTTP/1.1 on loopback (`127.0.0.1`,
//! and `::1` when the machine has it; its port taken by another program on
//! either, it doesn't serve), for `tailscale serve --bg
//! --https=<port> http://127.0.0.1:<gateway port>` to put HTTPS in front of
//! on the owner's tailnet. It serves at the root path, so a page's absolute
//! URLs work without touching the project, on its own port
//! ([`DEFAULT_PORT`], or `--web-gateway=PORT`) and the next three, each a
//! listener with one preview at a time ([`Pages`]) and, published, an address
//! of its own; one of those three it can't take, or that is a service's of
//! this machine, is left out. It runs exactly while phone
//! access ([`crate::web`]) serves. A connection carries one request after
//! another (HTTP/1.1 keep-alive, so `tailscale serve` needn't open one per
//! request), each read and checked anew, from admission on, exactly as the
//! first was; one that isn't let in is refused and the connection closed.
//!
//! - `GET /__gentle/open?code=<code>`: open the link [`Gate::link`] made
//!   with that code ([`Links`]: once, within [`LINK_LIFE`], only the preview
//!   and path it was made for, at the one listener it was made for; nothing
//!   else in the address counts). It gives the listener to that preview, and
//!   chooses it, its whole port and for as long as the browser
//!   keeps its cookies, not only that path nor that minute, kept in the
//!   listener's cookie [`COOKIE`] (`<machine>:<port>:<signature>`, the machine
//!   [`escaped`], signed with
//!   the gateway's key: [`Target::cookie`]), keeps the key in the cookie
//!   [`KEY_COOKIE`] (`Secure` too when `X-Forwarded-Proto` says `https`),
//!   and 303 to the path; or, when another preview had the listener, or this
//!   browser hasn't the cookies of this one, 200 with a page that has the browser clear what
//!   another stored (`Clear-Site-Data: "storage"`, which WebKit ignores on
//!   a redirect) and goes on to the path in its own place in the history
//!   ([`go_on`]). A request that isn't let in, can't be read, isn't a `GET`
//!   or that another origin's page makes, but to open it whole
//!   ([`from_elsewhere`]), doesn't spend the code; one that is does, also when its
//!   port, checked again then, is refused. Spent or late, it still takes the
//!   browser that has the cookies of that same preview to its page, which
//!   they open already. Refused for
//!   whatever reason, it is never answered at its own address, whose code
//!   may still be good, and which stays in the history every page shares:
//!   303 to the page that says why ([`turn_away`]). The key itself is in no
//!   address, message nor log: only in that cookie.
//! - `GET /__gentle/refused/<code>`: why a link wasn't opened, one of the
//!   fixed texts of [`Reason`], with its status.
//! - `GET /__gentle/health`: `{"ok":true}`.
//! - Any other path under `/__gentle/` is 404 (another method, 405): never
//!   the preview's; nor is one that is there once its repeated slashes are
//!   one (404).
//! - Everything else goes to the chosen preview, only with the key's cookie
//!   [`KEY_COOKIE`], a WebSocket's too: without it, or with another key,
//!   404 with nothing forwarded and nothing opened (checked once let in and
//!   its `Origin` checked, before its preview is read); 409 when none is
//!   chosen. The preview is the first value of the listener's [`COOKIE`] the
//!   gateway signed ([`Target::of`], checked in constant time); one it didn't
//!   sign is passed over, and it must be the one the listener has now, else
//!   409 too. Once its preview is chosen, a request that fetches a
//!   service worker ([`fetches_service_worker`]: a `Service-Worker`
//!   header, any value) gets 403 with nothing forwarded and nothing opened:
//!   a worker registered at the gateway's root would see and answer every
//!   request to the previews opened later, and the code in the phone's next
//!   `/__gentle/open`, so a project's service worker never
//!   runs in a preview. Its port is reached on its machine's loopback: this
//!   one's or, through the hub there is then, a stream of that machine's
//!   server ([`Upstream`]). All that follows is the same for both, but that a
//!   page of another machine isn't told that a spliced client sends no more:
//!   it is cut once [`SPLICE_LEFT`] passed.
//!   The request head is rewritten as if made on this machine
//!   ([`forward_head`]): `Host: localhost:<port>`, an `Origin`
//!   `http://localhost:<port>`, no header that says otherwise
//!   (`Tailscale-*`, `X-Forwarded-*`, `Forwarded`), none of what the
//!   owner's own proxy adds of who signed in ([`PROXY_HEADERS`],
//!   [`PROXY_COOKIE_STARTS`]), no [`COOKIE`] of any listener nor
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
//!   length, chunked, or until the dev server closes), without what it says
//!   for the whole origin, which the other previews share ([`ORIGIN_WIDE`],
//!   and a `Set-Cookie` of the gateway's own cookies), and but for two headers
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
//!
//! Who gets in: whom phone access lets in (`web::admit`): only connections
//! from this machine, naming it or its own MagicDNS name, with
//! `Tailscale-User-Login` this machine's owner in Tailscale, or without it
//! only with `--web-local`. Those headers any process of this machine can
//! send, so what keeps another account out is the key, as phone access's
//! prefix does there: kept owner-only beside it. There is no secret path: the cookies are `HttpOnly` and
//! `SameSite=Lax`, so a page of another site can't make the phone's browser
//! send them along with a subrequest, which then gets 404; nor can a
//! previewed page's scripts read the key, nor name another preview with a
//! [`COOKIE`] of their own for a path of theirs, which the browser would
//! send first: they can't sign it. A request
//! that names an `Origin` other than the gateway's own as the browser sees
//! it (the scheme `X-Forwarded-Proto` says, else `http`, and its `Host`; or
//! `null` when the browser says `Sec-Fetch-Site: same-origin`)
//! gets 403, a WebSocket's too; so does one the browser says another origin
//! made (`Sec-Fetch-Site`), a page at another listener's address too, which is
//! the same site and gets its cookies sent, but for a whole page opened from
//! there, not loaded ahead ([`from_elsewhere`]). Never previewed (403): port 0, phone
//! access's port and those the gateway serves on, so it never forwards to itself or
//! around phone access's prefix. Another machine refuses its own ports itself,
//! as each stream opens (403). One out of the list gets 404, before anything is
//! forwarded, and its pages lose their addresses ([`Gate::drop_unlisted`]); one
//! only paired, 403. What another machine says is shown escaped and cut
//! ([`no_stream`]). A proxy's
//! request (another host's URL, `CONNECT`, `*`) and a header value that
//! isn't UTF-8 get 400.
//!
//! Limits: [`CONNECTIONS`] at once on each of its ports, apart from phone
//! access's, so a page that uses up its own leaves the others theirs: one more
//! waits its turn, let go within [`WATCH_TICK`] once it leaves
//! ([`Waiting::left`]), and only past [`WAITING`] of those, or [`WAIT`],
//! gets 503 with `Retry-After: 1` and is closed (past [`REFUSING`] such
//! answers under way, closed at once), and the server's log says so once
//! for each burst, which ends only once a connection is taken with at most
//! [`REARM`] open; a request's head within phone access's read deadline (a
//! later one on a kept connection begins within [`KEEP_IDLE`]), with as
//! many headers and bytes (431 past them); a target goes on byte for byte,
//! but one of the gateway's own must decode as UTF-8 (400 otherwise); a body whose length can't be
//! told (both framings, another coding, differing lengths) gets 400, and an
//! upgrade carries none; the dev server reached within [`CONNECT_DEADLINE`]
//! on `127.0.0.1` or `::1`, or on another machine as [`Hub::open_stream`]
//! says (it waits its turn there, while the client does), answering HTTP/1.x
//! with a head of at most
//! [`ANSWER_HEAD_LIMIT`] bytes and [`ANSWER_HEADERS`] headers (502
//! otherwise). Each write to the dev server ends within phone
//! access's write deadline. A request's body may take as long as it needs
//! while it keeps coming; with nothing of it for [`BODY_IDLE`] while the
//! gateway waits for more (not for the dev server to take what came), the
//! dev server's connection is cut and the client gets 408, or only its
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
//! that stops sending, or is gone, which looks the same, tells the dev server
//! so, which may still answer for [`SPLICE_LEFT`]; then it is cut.
//! Closing, what the client still sends is read and dropped for up to
//! [`LINGER`], so the answer isn't lost to a reset.

mod pages;

use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context as _, Result};
use pi_rpc::remote::phone_serve::gateway_ports;
use pi_rpc::remote::proxy::WebProxy;
use pi_rpc::remote::relay::{OpenPage, PageAt};
use ring::hmac;
use serde_json::{Value, json};

use self::pages::Pages;

use crate::hub::pages::NoPages;
use crate::hub::streams::{NoStream, RemoteStream};
use crate::hub::{Hub, THIS};
use crate::pages_found::Found;
use crate::web::{self, Door, Listener, Request, Slot};

/// The port the gateway listens on unless told another; the next three too
/// ([`gateway_ports`]).
pub const DEFAULT_PORT: u16 = 47474;

/// How long another machine has to say its pages: long enough for a busy one
/// to look for them, and for someone to wait looking at the phone.
const PAGES_DEADLINE: Duration = Duration::from_secs(8);

/// Why this machine's port isn't opened as a page: a service of its own has
/// it. None for any other.
pub type OwnPort = Box<dyn Fn(u16) -> Option<(Reason, String)> + Send + Sync>;

/// The hub that reaches the other machines now; none while nothing does.
pub type Machines = Box<dyn Fn() -> Option<Arc<Hub>> + Send + Sync>;

/// How long another machine has to say whether a page answers there, before a
/// link to it is made.
pub const CHECK_DEADLINE: Duration = Duration::from_secs(30);

/// Why `port` is one of this machine's own: phone access's `phone`, one of
/// `links`, which links open through, or as `own` says.
pub fn own_port(port: u16, phone: u16, links: &[u16], own: &OwnPort) -> Option<(Reason, String)> {
    if port == phone {
        return Some((Reason::PhoneAccess, "it is phone access's".into()));
    }
    if links.contains(&port) {
        let why = "it is one of those links open through";
        return Some((Reason::Links, why.into()));
    }
    own(port)
}

/// Whether every port is refused now, as which one the desktop app's device
/// hub has can't be read ([`Reason::DevicesUnread`]).
pub fn opens_none(own: &OwnPort) -> bool {
    // A service's own port gives its own reason: of these, at most three
    // are one's (the tailnet's, the agents' and the pairing host's).
    (1..=4).any(|port| matches!(own(port), Some((Reason::DevicesUnread, _))))
}

/// Why a link isn't opened, as the page that says so knows it: only its
/// [`Self::code`] is in that page's address, so a link can't have it show
/// words of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    NotLetIn,
    Code,
    Request,
    Method,
    Late,
    TooLong,
    Busy,
    Machine,
    Paired,
    OutOfReach,
    TooOld,
    OwnPort,
    NoAnswer,
    NoPort,
    PhoneAccess,
    Links,
    Tailnet,
    Agents,
    Pairing,
    Devices,
    DevicesUnread,
    Elsewhere,
    Stopping,
}

impl Reason {
    const ALL: [Self; 23] = [
        Self::NotLetIn,
        Self::Code,
        Self::Request,
        Self::Method,
        Self::Late,
        Self::TooLong,
        Self::Busy,
        Self::Machine,
        Self::Paired,
        Self::OutOfReach,
        Self::TooOld,
        Self::OwnPort,
        Self::NoAnswer,
        Self::NoPort,
        Self::PhoneAccess,
        Self::Links,
        Self::Tailnet,
        Self::Agents,
        Self::Pairing,
        Self::Devices,
        Self::DevicesUnread,
        Self::Elsewhere,
        Self::Stopping,
    ];

    /// Its name in the address of its page, the status that page has, and
    /// what it says.
    fn said(self) -> (&'static str, u16, &'static str) {
        match self {
            Self::NotLetIn => (
                "not-let-in",
                403,
                "This link wasn't opened: only this machine's owner is let in.",
            ),
            Self::Code => (
                "code",
                404,
                "This link wasn't opened: a link opens once, within a minute of being made, and \
                 this one was used already (an app that previews links does that too), is older, \
                 gave its address up to another page, or was made before this machine last \
                 started sharing links. Open it again from where it came from, or make another \
                 with `gentle-shell-server link`.",
            ),
            Self::Request => (
                "request",
                400,
                "This link wasn't opened: the request for it can't be read.",
            ),
            Self::Method => (
                "method",
                405,
                "This link wasn't opened: links are opened with GET only.",
            ),
            Self::Late => (
                "late",
                408,
                "This link wasn't opened: the request for it took too long to arrive.",
            ),
            Self::TooLong => (
                "too-long",
                431,
                "This link wasn't opened: the request for it is too long.",
            ),
            Self::Busy => (
                "busy",
                503,
                "This link wasn't opened: too many connections were open at once. Open it again.",
            ),
            Self::Machine => (
                "machine",
                404,
                "This link wasn't opened: its machine isn't in this one's list. Add it in Gentle \
                 Shell Desktop under Configuration > Remote access, and make another.",
            ),
            Self::Paired => (
                "paired",
                403,
                "This link wasn't opened: its machine was only added with a pairing link, which \
                 this one can't reach it by. Add it by SSH or Tailscale, and make another.",
            ),
            Self::OutOfReach => (
                "out-of-reach",
                502,
                "This link wasn't opened: its machine can't be reached now. Check that it is on \
                 and connected.",
            ),
            Self::TooOld => (
                "too-old",
                501,
                "This link wasn't opened: its machine's gentle-shell-server is too old to open \
                 its pages. Update it there.",
            ),
            Self::OwnPort => (
                "own-port",
                403,
                "This link wasn't opened: its port is one of its machine's own services', never \
                 a page's.",
            ),
            Self::NoAnswer => (
                "no-answer",
                502,
                "This link wasn't opened: nothing answers on its port. Start its page again.",
            ),
            Self::NoPort => (
                "no-port",
                403,
                "This link wasn't opened: no page is ever on port 0.",
            ),
            Self::PhoneAccess => (
                "phone-access",
                403,
                "This link wasn't opened: its port is phone access's, never a page's.",
            ),
            Self::Links => (
                "links",
                403,
                "This link wasn't opened: its port is one of those links open through, never a \
                 page's.",
            ),
            Self::Tailnet => (
                "tailnet",
                403,
                "This link wasn't opened: its port is this server's own, for the tailnet.",
            ),
            Self::Agents => (
                "agents",
                403,
                "This link wasn't opened: its port is this server's own, for messages between \
                 agents.",
            ),
            Self::Pairing => (
                "pairing",
                403,
                "This link wasn't opened: its port is this server's own, for devices that pair.",
            ),
            Self::Devices => (
                "devices",
                403,
                "This link wasn't opened: its port is the desktop app's device hub's.",
            ),
            Self::DevicesUnread => (
                "devices-unread",
                403,
                "This link wasn't opened: which port the desktop app's device hub has can't be \
                 read (devices/hub.json in the app's data), so no port is opened.",
            ),
            Self::Elsewhere => (
                "elsewhere",
                403,
                "This link wasn't opened: it opens only as a page of its own, never inside \
                 another nor before you open it.",
            ),
            Self::Stopping => (
                "stopping",
                403,
                "This link wasn't opened: this machine's server is stopping.",
            ),
        }
    }

    pub fn code(self) -> &'static str {
        self.said().0
    }

    fn status(self) -> u16 {
        self.said().1
    }

    /// The one named `code`.
    fn named(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|reason| reason.code() == code)
    }
}

/// Why a request isn't served: which [`Reason`], and in detail.
type Refused = (Reason, String);

/// Why the page at `target`, another machine's, isn't reached: what that
/// machine says of it cut, and escaped, as anything else that isn't ours.
fn no_stream(target: &Target, why: NoStream) -> Refused {
    let machine = web::for_log(&target.machine);
    let said = |why: &str| web::for_log(why);
    match why {
        NoStream::Unknown => (
            Reason::Machine,
            format!("there is no machine {machine} in this one's list"),
        ),
        NoStream::Paired => (
            Reason::Paired,
            format!(
                "{machine} was only added with a pairing link, which this machine can't reach it \
                 by: add it by SSH or Tailscale"
            ),
        ),
        NoStream::OutOfReach(why) => (
            Reason::OutOfReach,
            format!("{machine} can't be reached: {}", said(&why)),
        ),
        NoStream::TooOld => (
            Reason::TooOld,
            format!(
                "the gentle-shell-server of {machine} is too old to open its pages: update it there"
            ),
        ),
        NoStream::OwnPort { why, .. } => (
            Reason::OwnPort,
            format!("{machine} refused it: {}", said(&why)),
        ),
        NoStream::NoAnswer => (Reason::NoAnswer, format!("nothing answers on {target}")),
        NoStream::Refused(why) => (
            Reason::OutOfReach,
            format!("{machine} refused it: {}", said(&why)),
        ),
        NoStream::Busy(why) => (
            Reason::Busy,
            format!("too many connections to {machine} are open: {}", said(&why)),
        ),
        NoStream::Gone => (
            Reason::OutOfReach,
            format!("{machine} can't be reached: it did not answer in time"),
        ),
    }
}

/// [`no_stream`] for `machine` itself, whatever its port.
fn no_machine(machine: &str, why: NoStream) -> Refused {
    let target = Target {
        machine: machine.into(),
        port: 0,
    };
    no_stream(&target, why)
}

/// How the cookies that name a listener's preview begin; `_<listener>`
/// follows ([`cookie_name`]), since the browser sends each listener those of
/// all: `<machine>:<port>:<signature>`, the signature the gateway's key's
/// ([`Target::cookie`]).
const COOKIE: &str = "__gentle_target";

/// The cookie that carries the gateway's key ([`Gate::key`]), which every
/// proxied request needs.
const KEY_COOKIE: &str = "__gentle_key";

/// Where the gateway's own paths are, never the preview's.
const RESERVED: &str = "/__gentle/";

/// The path that opens a page, with a link's code in its query.
const OPEN: &str = "/__gentle/open";

/// Where the pages that say why a link wasn't opened are: a [`Reason::code`]
/// follows.
const REFUSED: &str = "/__gentle/refused/";

/// The headers a proxy that knows who signed in sets besides the one the
/// gateway reads, all credentials or names of the owner: Cloudflare Access's
/// and oauth2-proxy's by how they begin, Authelia's (and others') whole.
/// Lowercase. `X-Forwarded-*` never passes, whoever set it.
const PROXY_HEADER_STARTS: [&str; 2] = ["cf-access-", "x-auth-request-"];
const PROXY_HEADERS: [&str; 4] = [
    "remote-user",
    "remote-email",
    "remote-groups",
    "remote-name",
];

/// How the cookies those proxies keep who signed in with begin: Cloudflare
/// Access's, and oauth2-proxy's (`_oauth2_proxy_0`, `_oauth2_proxy_csrf`).
const PROXY_COOKIE_STARTS: [&str; 2] = ["CF_Authorization", "_oauth2_proxy"];

/// What an answer says for its whole origin, not only its page, in
/// lowercase: every preview and the gateway share it, so none of it is passed
/// on. Where the browser reports the addresses of pages opened later (`NEL`
/// and the endpoints it and others name), wiping what the origin keeps, the
/// gateway's cookies too, another server for all of it (`Alt-Svc`), HTTPS
/// only for every port of its name, what every later request tells
/// (`Accept-CH`), and a session whose renewals hold them up.
///
/// Passed on, since they act on their own page only: `Content-Security-Policy`
/// (its `report-to` names no endpoint without the headers here, and its
/// `report-uri` hears only of that page, whose scripts could tell the same),
/// `Cross-Origin-*`, `Permissions-Policy`. `Service-Worker-Allowed` counts
/// only on a worker's script, never fetched here ([`fetches_service_worker`]).
const ORIGIN_WIDE: [&str; 10] = [
    "nel",
    "report-to",
    "reporting-endpoints",
    "clear-site-data",
    "alt-svc",
    "strict-transport-security",
    "accept-ch",
    "critical-ch",
    "secure-session-registration",
    "sec-session-registration",
];

/// How long a link opens its page from when it is made.
const LINK_LIFE: Duration = Duration::from_secs(60);

/// The most links kept at once, opened ones too; making one more forgets the
/// oldest.
const LINKS: usize = 64;

/// The most connections each of its ports serves at once, spliced ones
/// included.
const CONNECTIONS: usize = 128;

/// The most connections past [`CONNECTIONS`] that wait for one to end at
/// each of its ports: with those, two browsers with the 250 requests at once
/// that Go's HTTP/2, `tailscale serve`'s, lets each make, a connection for
/// each.
const WAITING: usize = 384;

/// How long one waits; then, or past [`WAITING`], it is told so (503).
const WAIT: Duration = Duration::from_secs(30);

/// The most connections being told so at once; one more waits for that, or,
/// past [`WAITING`], is closed at once.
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

/// How often a client whose answer isn't all passed on is looked at, one that
/// waits its turn too.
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

/// Close a preview's connection, from any thread.
type Cut = Arc<dyn Fn() + Send + Sync>;

/// The gateway listening.
pub struct Running {
    pub port: u16,
    /// The ports it serves on: that one and those of the next three it could
    /// take.
    pub listeners: Vec<u16>,
    /// The rest of those, each with why it doesn't.
    pub left_out: Vec<(u16, String)>,
    /// Phone access's port, which it never forwards to.
    pub phone: u16,
    /// The proxy settings it lets in by: it is served again when they change.
    pub proxy: WebProxy,
    /// What makes links to it, at whichever address; they die with it.
    pub gate: Arc<Gate>,
    stop: Arc<AtomicBool>,
    threads: Vec<std::thread::JoinHandle<()>>,
    spliced: Arc<Spliced>,
}

impl Running {
    /// Stop listening and cut every spliced connection: once this returns,
    /// nothing listens on its ports.
    pub fn stop(self) {
        self.stop.store(true, Ordering::SeqCst);
        for thread in self.threads {
            let _ = thread.join();
        }
        self.spliced.cut();
    }
}

/// The gateway bound to its ports, not serving yet.
pub struct Bound {
    port: u16,
    key: String,
    pages: Pages,
    /// Each port's.
    listeners: Vec<(u16, Vec<Listener>)>,
    left_out: Vec<(u16, String)>,
}

/// The one address besides loopback the owner's `proxy` reaches this machine
/// on, where the gateway listens then as phone access does; none on loopback.
pub fn address(proxy: &WebProxy) -> Option<IpAddr> {
    proxy
        .bind
        .filter(|address| !address.to_canonical().is_loopback())
}

/// Take `port` for the gateway: on the address `proxy` names ([`address`]),
/// else on `127.0.0.1` and, when the machine has it, `::1`, failing when
/// another program holds either. It lets in with the key kept in
/// `<state>/gateway-key` for whom `proxy` lets in ([`web::secret`]). The
/// next ones ([`gateway_ports`]) alike, but one that can't be taken is left
/// out.
pub fn bind(port: u16, state: &Path, proxy: &WebProxy) -> Result<Bound> {
    let what = "the preview gateway's key";
    let (key, changed) = web::secret(state, web::GATEWAY_KEY, &proxy.identity(), what)?;
    if changed {
        eprintln!("preview gateway: its key changed with who is let in; open links again");
    }
    let mut listeners = vec![(port, listen(port, proxy)?)];
    let mut left_out = Vec::new();
    for port in gateway_ports(port).skip(1) {
        match listen(port, proxy) {
            Ok(taken) => listeners.push((port, taken)),
            Err(error) => left_out.push((port, format!("{error:#}"))),
        }
    }
    Ok(Bound {
        port,
        key,
        pages: Pages::load(state, proxy.identity()),
        listeners,
        left_out,
    })
}

/// Take `port`, as [`bind`] says.
fn listen(port: u16, proxy: &WebProxy) -> Result<Vec<Listener>> {
    let mut listeners = Vec::new();
    let own = address(proxy);
    let first = own.unwrap_or(Ipv4Addr::LOCALHOST.into());
    listeners
        .push(Listener(TcpListener::bind((first, port)).with_context(
            || format!("could not listen on {first} port {port}"),
        )?));
    if own.is_none() {
        listen_on_ipv6(port, &mut listeners)?;
    }
    for listener in &listeners {
        // Polled, so a stop needs no caller to wake it.
        listener.0.set_nonblocking(true)?;
    }
    Ok(listeners)
}

/// Take `::1`'s `port` too, when the machine has it.
fn listen_on_ipv6(port: u16, listeners: &mut Vec<Listener>) -> Result<()> {
    match TcpListener::bind((Ipv6Addr::LOCALHOST, port)) {
        Ok(listener) => listeners.push(Listener(listener)),
        // Another program's: a route to `[::1]` would hand it the key's
        // cookie.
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
    Ok(())
}

impl Bound {
    /// Serve this machine's pages beside phone access on `phone`, letting in
    /// whom it does with `proxy` and `local` (`--web-local`), and never on a
    /// port `own` says is this machine's own, nor on one of those itself but
    /// its first. Failing, nothing it started is left listening.
    /// Other machines' pages go through the hub `machines` gives.
    pub fn serve(
        self,
        phone: u16,
        local: bool,
        proxy: &WebProxy,
        own: OwnPort,
        machines: Machines,
    ) -> Result<Running> {
        let (own, machines) = (Arc::new(own), Arc::new(machines));
        let book = Arc::new(Mutex::new(Book {
            pages: self.pages,
            links: Links::default(),
        }));
        let hosts = proxy.gateway_hosts();
        // While the device hub's port can't be read, one stays: the hub would
        // hold it.
        let mut left_out = self.left_out;
        let (listeners, _): (Vec<_>, Vec<_>) =
            self.listeners
                .into_iter()
                .partition(|(port, _)| match own(*port) {
                    Some((reason, why))
                        if *port != self.port
                            && !matches!(reason, Reason::DevicesUnread | Reason::Stopping) =>
                    {
                        left_out.push((*port, format!("port {port} isn't used: {why}")));
                        false
                    }
                    _ => true,
                });
        left_out.sort();
        let ports: Vec<u16> = listeners.iter().map(|(port, _)| *port).collect();
        let gate = |listener: u16| {
            // The owner's proxy serves each under a name of its own.
            let at = usize::from(listener - self.port);
            let door = WebProxy {
                host: hosts.get(at).map(ToString::to_string),
                ..proxy.clone()
            };
            Arc::new(Gate {
                port: listener,
                ports: ports.clone(),
                phone,
                own: own.clone(),
                machines: machines.clone(),
                door: Door::new(local, door),
                key: self.key.clone(),
                book: book.clone(),
                answer_deadline: limit("ANSWER", ANSWER_DEADLINE),
                body_idle: limit("BODY", BODY_IDLE),
            })
        };
        let mut running = Running {
            port: self.port,
            listeners: ports.clone(),
            left_out,
            phone,
            proxy: proxy.clone(),
            gate: gate(self.port),
            stop: Arc::new(AtomicBool::new(false)),
            threads: Vec::new(),
            spliced: Arc::default(),
        };
        for (port, listeners) in listeners {
            let gate = gate(port);
            let open = Arc::new(AtomicUsize::new(0));
            let busy = Arc::new(Busy::default());
            for listener in listeners {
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
        }
        let ports: Vec<String> = running.listeners.iter().map(u16::to_string).collect();
        eprintln!(
            "preview gateway: listening on {} port {}",
            address(proxy).unwrap_or(Ipv4Addr::LOCALHOST.into()),
            ports.join(", ")
        );
        for (_, why) in &running.left_out {
            eprintln!("preview gateway: {why}");
        }
        Ok(running)
    }
}

/// A moment on both clocks: what the machine has been awake for, which is all
/// `Instant` counts on some systems, and the time of day, which anyone may
/// set.
type Moment = (Instant, SystemTime);

/// This moment.
fn now() -> Moment {
    (Instant::now(), SystemTime::now())
}

/// A link made to be opened once.
struct Link {
    /// What names it: 64 hex digits (256 random bits).
    code: String,
    /// The one listener it opens at.
    listener: u16,
    target: Target,
    path: String,
    /// It is late once either clock gets here: a time of day set back never
    /// makes it last longer.
    until: Moment,
    spent: bool,
}

impl Link {
    fn in_time(&self, now: Moment) -> bool {
        now.0 < self.until.0 && now.1 < self.until.1
    }
}

/// The links made and not forgotten yet, oldest first: at most [`LINKS`], in
/// memory only. Those that no longer open stay among them, for the browser
/// that opened one before.
#[derive(Default)]
struct Links(VecDeque<Link>);

impl Links {
    /// Keep a link to `path` on `target` at `listener`, made `now`; its code.
    fn make(&mut self, listener: u16, target: Target, path: &str, now: Moment) -> Result<String> {
        let code = crate::local::token()?;
        if self.0.len() == LINKS {
            self.0.pop_front();
        }
        self.0.push_back(Link {
            code: code.clone(),
            listener,
            target,
            path: path.to_string(),
            until: (now.0 + LINK_LIFE, now.1 + LINK_LIFE),
            spent: false,
        });
        Ok(code)
    }

    /// What the link with `code` opens at `listener`, its own, at `now`,
    /// which spends it, and whether it opened it: spent before or late, it
    /// doesn't, and is nothing unless the browser already `has` its target.
    fn open(
        &mut self,
        code: &str,
        listener: u16,
        now: Moment,
        has: Option<&Target>,
    ) -> Option<(Target, String, bool)> {
        let link = self
            .0
            .iter_mut()
            .find(|link| web::same_secret(code, &link.code) && link.listener == listener)?;
        let opens = !std::mem::replace(&mut link.spent, true) && link.in_time(now);
        (opens || has == Some(&link.target))
            .then(|| (link.target.clone(), link.path.clone(), opens))
    }

    /// The page of the last link that would still open at `listener` `now`.
    fn waiting(&self, listener: u16, now: Moment) -> Option<&Target> {
        let mut links = self.0.iter().rev();
        links
            .find(|link| link.listener == listener && !link.spent && link.in_time(now))
            .map(|link| &link.target)
    }
}

/// Which page each listener has, and the links made: one for them all.
struct Book {
    pages: Pages,
    links: Links,
}

impl Book {
    /// Which of the `published` addresses, each its listener's, a link to
    /// `target` opens at: that of the page on `replace`, whose link, not
    /// opened yet, opens nothing any more; none given, the one `target` has,
    /// else a free one, else the only one there is. An address is held for a
    /// page from when its link is made, for as long as that would open. None:
    /// why, and the pages that have them when every one is.
    fn place(
        &mut self,
        target: &Target,
        published: &[(u16, String)],
        replace: Option<&PageAt>,
        now: Moment,
    ) -> Result<usize, NoLink> {
        let has: Vec<Option<Target>> = published
            .iter()
            .map(|(listener, _)| {
                let waiting = self.links.waiting(*listener, now);
                waiting.or(self.pages.get(*listener)).cloned()
            })
            .collect();
        let find = |wanted: Option<&Target>| has.iter().position(|page| page.as_ref() == wanted);
        let its_own = find(Some(target));
        if let Some(replace) = replace {
            if let Some(at) = its_own {
                let (page, address) = (target.named(), &published[at].1);
                let why = format!(
                    "the page on {page} has an address already, {address}: leave --replace out"
                );
                return Err(why.into());
            }
            let on = |page: &Target| {
                let machine = replace.machine.as_ref();
                page.port == replace.port && machine.is_none_or(|machine| *machine == page.machine)
            };
            let named: Vec<(usize, &Target)> = has
                .iter()
                .enumerate()
                .filter_map(|(at, page)| Some((at, page.as_ref().filter(|page| on(page))?)))
                .collect();
            let at = match named[..] {
                [(at, _)] => at,
                [] => {
                    let machine = replace.machine.clone().unwrap_or(THIS.into());
                    let gone = Target {
                        machine,
                        port: replace.port,
                    };
                    let why = format!(
                        "no address links open at has a page on {} to replace: leave --replace out",
                        gone.named()
                    );
                    return Err(why.into());
                }
                // Never guessed.
                _ => {
                    let each: Vec<String> = named
                        .iter()
                        .map(|(_, page)| format!("--replace={}", page.whole()))
                        .collect();
                    let why = format!(
                        "port {} is open of more than one machine: say which gives its address \
                         up, {}",
                        replace.port,
                        each.join(" or ")
                    );
                    return Err(why.into());
                }
            };
            let listener = published[at].0;
            let links = &mut self.links.0;
            links.retain(|link| link.listener != listener || link.spent);
            return Ok(at);
        }
        if let Some(at) = its_own.or_else(|| find(None)) {
            return Ok(at);
        }
        if published.len() == 1 {
            return Ok(0);
        }
        let pages: Vec<(&Target, &str)> = has
            .iter()
            .flatten()
            .zip(published)
            .map(|(page, (_, url))| (page, url.as_str()))
            .collect();
        Err(NoLink::full(&pages))
    }

    /// Forget the pages, and the links to them, that `kept` doesn't take.
    fn retain(&mut self, kept: impl Fn(&Target) -> bool) {
        self.links.0.retain(|link| kept(&link.target));
        self.pages.retain(kept);
    }
}

/// Why there is no link, by its name too for another machine's page or when
/// nothing answers there, and the pages that have every address, when that is
/// why.
pub struct NoLink {
    pub why: String,
    pub reason: Option<&'static str>,
    pub pages: Vec<OpenPage>,
}

impl From<String> for NoLink {
    fn from(why: String) -> Self {
        Self {
            why,
            reason: None,
            pages: Vec::new(),
        }
    }
}

impl NoLink {
    fn full(pages: &[(&Target, &str)]) -> Self {
        let mut why = "every address links open at has a page:\n".to_string();
        for (page, url) in pages {
            why.push_str(&format!("  {} at {url}\n", page.named()));
        }
        let one = pages.first().map_or_else(String::new, |(one, _)| {
            let same = pages.iter().filter(|(page, _)| page.port == one.port);
            if same.count() > 1 {
                one.whole()
            } else {
                one.port.to_string()
            }
        });
        why.push_str(&format!(
            "Say which one gives its address up: --replace={one}, for one"
        ));
        let pages = pages.iter().map(|(page, url)| OpenPage {
            machine: (!page.is_here()).then(|| page.machine.clone()),
            port: page.port,
            url: url.to_string(),
        });
        Self {
            pages: pages.collect(),
            ..why.into()
        }
    }
}

/// Who gets in at one listener, which ports are never previewed, and, shared
/// by all, which page each has and the links made.
pub struct Gate {
    /// Its listener's.
    port: u16,
    /// Every one the gateway serves on.
    ports: Vec<u16>,
    phone: u16,
    own: Arc<OwnPort>,
    machines: Arc<Machines>,
    door: Door,
    /// The secret it lets in with: 64 hex digits, owner-only in
    /// `<state>/gateway-key`.
    key: String,
    book: Arc<Mutex<Book>>,
    /// How long a dev server may take to begin its answer once its request
    /// is all sent: [`ANSWER_DEADLINE`].
    answer_deadline: Duration,
    /// How long a request's body may stop coming: [`BODY_IDLE`].
    body_idle: Duration,
}

impl Gate {
    /// The address that opens `path` on `port` of `machine`, this one or
    /// another of the list, once ([`Links`]), at one of the public addresses
    /// `published` says the listeners have (`https://<host>[:<port>]`), asked
    /// only when it can be opened, `replace` as [`Book::place`] says; why there
    /// is none. Something must answer there, so a mistyped port takes no
    /// address, and only another machine knows which of its ports are its own.
    pub fn link(
        &self,
        machine: &str,
        port: u16,
        path: &str,
        replace: Option<&PageAt>,
        published: impl FnOnce() -> Result<Vec<(u16, String)>, String>,
    ) -> Result<String, NoLink> {
        if !on_the_preview(path) {
            let why = "a link's path must be one on the page's server: it starts with one /";
            return Err(why.to_string().into());
        }
        let target = Target {
            machine: machine.into(),
            port,
        };
        let refused = |(reason, why): Refused| NoLink {
            reason: (!target.is_here() || reason == Reason::NoAnswer).then(|| reason.code()),
            ..why.into()
        };
        self.previewable(&target).map_err(refused)?;
        let until = Instant::now() + CHECK_DEADLINE;
        let reached = self.reach(&target, &|| Instant::now() >= until);
        reached
            .map_err(|why| refused(no_stream(&target, why)))?
            .end();
        let published = published()?;
        let mut book = self.book.lock().unwrap();
        let (listener, address) = &published[book.place(&target, &published, replace, now())?];
        let code = book
            .links
            .make(*listener, target, path, now())
            .map_err(|error| format!("could not make a link: {error:#}"))?;
        Ok(format!("{address}{OPEN}?code={code}"))
    }

    /// Whether `given` is its key, compared in constant time.
    fn is_key(&self, given: &str) -> bool {
        web::same_secret(given, &self.key)
    }

    /// Whether `request` carries its key in [`KEY_COOKIE`].
    fn keyed(&self, request: &Request) -> bool {
        cookies(request, KEY_COOKIE).any(|given| self.is_key(given))
    }

    /// Whether what this machine serves on `port` may be opened, by the rule
    /// links are made and opened by.
    pub fn opens(&self, port: u16) -> bool {
        self.previewable(&here(port)).is_ok()
    }

    /// Whether it opens no port of this machine now ([`opens_none`]).
    pub fn opens_none(&self) -> bool {
        opens_none(&self.own)
    }

    /// The machines of `list`, the host's, but this one, in its order, as the
    /// phone gets them: `id`, `name`, `os` once known, and the `reason` no
    /// page of it opens now, if any.
    pub fn machines(&self, list: &[Value]) -> Vec<Value> {
        let Ok(hub) = self.hub() else {
            return Vec::new();
        };
        let others = hub.others(list).into_iter().map(|other| {
            let mut machine = json!({"id": other.id, "name": other.name, "os": other.os});
            if let Some(why) = other.closed {
                machine["reason"] = json!(no_machine(&other.id, why).0.code());
            }
            machine
        });
        others.collect()
    }

    /// The pages `machine`, another of the list, says its projects serve,
    /// within [`PAGES_DEADLINE`]; why it didn't.
    pub fn pages_of(&self, machine: &str) -> Result<Found, (Reason, String)> {
        let found = self
            .hub()
            .map_err(NoPages::Machine)
            .and_then(|hub| hub.pages(machine, PAGES_DEADLINE));
        found.map_err(|why| match why {
            NoPages::Machine(why) => no_machine(machine, why),
            NoPages::Late => (
                Reason::Late,
                format!(
                    "{} did not say its pages within {PAGES_DEADLINE:?}: ask again, or type the \
                     port by hand",
                    web::for_log(machine)
                ),
            ),
        })
    }

    /// Whether `target` may be previewed; why not.
    fn previewable(&self, target: &Target) -> Result<(), Refused> {
        let own = match target.port {
            0 => Some((Reason::NoPort, "no page is on it".to_string())),
            // Another machine says which are its own as each stream opens.
            _ if !target.is_here() => None,
            port => own_port(port, self.phone, &self.ports, &self.own),
        };
        if let Some((reason, why)) = own {
            let port = target.port;
            return Err((
                reason,
                format!("port {port} can't be opened as a page: {why}"),
            ));
        }
        if target.is_here() {
            return Ok(());
        }
        let hub = self.hub();
        hub.and_then(|hub| hub.follows(&target.machine))
            .map_err(|why| no_stream(target, why))
    }

    /// The hub now, which may be another than the one before.
    fn hub(&self) -> Result<Arc<Hub>, NoStream> {
        let why = "this machine doesn't follow the others now";
        (self.machines)().ok_or_else(|| NoStream::OutOfReach(why.into()))
    }

    /// Forget the pages of the machines no longer in the list, as it stands,
    /// and the links to them: their addresses are free, and they don't come
    /// back with their machine.
    pub fn drop_unlisted(&self) {
        if let Some(hub) = (self.machines)() {
            let mut book = self.book.lock().unwrap();
            book.retain(|page| page.is_here() || hub.follows(&page.machine).is_ok());
        }
    }

    /// The scheme the browser reached the gateway by: HTTPS through the
    /// owner's proxy, whatever it says of its own hop; else what
    /// `X-Forwarded-Proto` says (`tailscale serve`'s HTTPS), else `http`.
    /// Lowercase.
    fn scheme(&self, request: &Request) -> String {
        if self.door.is_public(request) {
            return "https".into();
        }
        request
            .header("x-forwarded-proto")
            .and_then(|proto| proto.split(',').next())
            .map_or_else(
                || "http".to_string(),
                |proto| proto.trim().to_ascii_lowercase(),
            )
    }

    /// A connection to `target`'s port on its machine's loopback, waited for
    /// while `gone` says nobody left.
    fn reach(&self, target: &Target, gone: &dyn Fn() -> bool) -> Result<Upstream, NoStream> {
        if target.is_here() {
            let socket = connect(target.port).ok_or(NoStream::NoAnswer)?;
            let _ = socket.set_write_timeout(Some(web::WRITE_DEADLINE));
            return Ok(Upstream::Here(socket));
        }
        let hub = self.hub()?;
        let stream = hub.open_stream(&target.machine, target.port, self.port, gone)?;
        stream.set_write_timeout(Some(web::WRITE_DEADLINE));
        Ok(Upstream::There(stream))
    }
}

/// A connection to a page's server, on this machine or through another's.
enum Upstream {
    Here(TcpStream),
    There(RemoteStream),
}

impl Upstream {
    fn try_clone(&self) -> std::io::Result<Self> {
        Ok(match self {
            Self::Here(socket) => Self::Here(socket.try_clone()?),
            Self::There(stream) => Self::There(stream.clone()),
        })
    }

    /// Another machine's page isn't told that only the writes ended.
    fn shutdown(&self, how: Shutdown) {
        match self {
            Self::Here(socket) => {
                let _ = socket.shutdown(how);
            }
            Self::There(stream) => stream.shutdown(how),
        }
    }

    fn end(&self) {
        self.shutdown(Shutdown::Both);
    }
}

impl Read for Upstream {
    fn read(&mut self, to: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Self::Here(socket) => socket.read(to),
            Self::There(stream) => stream.read(to),
        }
    }
}

impl Write for Upstream {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        match self {
            Self::Here(socket) => socket.write(bytes),
            Self::There(stream) => stream.write(bytes),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Self::Here(socket) => socket.flush(),
            Self::There(stream) => stream.flush(),
        }
    }
}

/// Cuts its preview's connection once dropped.
struct Cutting(Cut);

impl Drop for Cutting {
    fn drop(&mut self) {
        (self.0)();
    }
}

/// A preview: a port on a machine.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Target {
    machine: String,
    port: u16,
}

/// Its port and its machine, as what goes wrong with it says it.
impl std::fmt::Display for Target {
    fn fmt(&self, to: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.is_here() {
            write!(to, "port {} of this machine", self.port)
        } else {
            write!(to, "port {} of {}", self.port, web::for_log(&self.machine))
        }
    }
}

impl Target {
    /// Whether it is on this machine.
    fn is_here(&self) -> bool {
        self.machine == THIS
    }

    /// It among the pages open: this machine's by its port only.
    fn named(&self) -> String {
        if self.is_here() {
            format!("port {}", self.port)
        } else {
            self.to_string()
        }
    }

    /// It as `--replace` names it when its port alone doesn't.
    fn whole(&self) -> String {
        format!("{}:{}", web::for_log(&self.machine), self.port)
    }

    /// Its [`COOKIE`] value at `listener`: `<machine>:<port>`, the machine
    /// escaped ([`escaped`]), then `:` and
    /// the signature of that there ([`signed_at`]) with the gateway's `key`
    /// ([`signer`]), in lowercase hex.
    fn cookie(&self, listener: u16, key: &str) -> String {
        let named = format!("{}:{}", escaped(&self.machine), self.port);
        let signature = hmac::sign(&signer(key), signed_at(listener, &named).as_bytes());
        let hex: String = signature
            .as_ref()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        format!("{named}:{hex}")
    }

    /// The preview `request`'s cookie of `listener` names: the first of its
    /// values signed with the gateway's `key` and well formed, in the order sent.
    /// One it didn't sign (a previewed page's script can set one for a path
    /// of its own, which the browser sends first) is passed over.
    fn of(request: &Request, listener: u16, key: &str) -> Option<Self> {
        let signer = signer(key);
        cookies(request, &cookie_name(listener))
            .find_map(|value| Self::signed(value, listener, &signer))
    }

    /// The preview a [`COOKIE`] `value` names, when `signer` signed it for
    /// `listener` and it is only as [`Self::cookie`] writes it.
    fn signed(value: &str, listener: u16, signer: &hmac::Key) -> Option<Self> {
        let (named, signature) = value.rsplit_once(':')?;
        let (machine, port) = named.rsplit_once(':')?;
        let signature = signature_bytes(signature)?;
        // In constant time.
        hmac::verify(signer, signed_at(listener, named).as_bytes(), &signature).ok()?;
        Some(Self {
            machine: web::decode(machine)?,
            port: port.parse().ok()?,
        })
    }
}

/// `machine`, whatever text it is, as a cookie's value may hold it: `%XX` for
/// each byte but letters, digits and `-._~`.
fn escaped(machine: &str) -> String {
    let plain = |byte: &u8| byte.is_ascii_alphanumeric() || b"-._~".contains(byte);
    machine
        .bytes()
        .map(|byte| match byte {
            byte if plain(&byte) => char::from(byte).to_string(),
            byte => format!("%{byte:02X}"),
        })
        .collect()
}

/// The name of `listener`'s [`COOKIE`].
fn cookie_name(listener: u16) -> String {
    format!("{COOKIE}_{listener}")
}

/// Whether the cookie called `name` is one of the gateway's own, whichever
/// listener's.
fn is_own_cookie(name: &[u8]) -> bool {
    name == KEY_COOKIE.as_bytes() || name.starts_with(COOKIE.as_bytes())
}

/// What the signature of a [`COOKIE`] value that says `named` covers: the
/// listener too, so it is worth nothing at another.
fn signed_at(listener: u16, named: &str) -> String {
    format!("{listener}:{named}")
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

/// Whether `client` left already, or sends no more, as [`watch`] tells it:
/// what it sent and nobody read yet keeps it there.
fn gone(client: &TcpStream) -> bool {
    if client.set_nonblocking(true).is_err() {
        return true;
    }
    let left = match client.peek(&mut [0u8; 1]) {
        Ok(came) => came == 0,
        Err(error) => !nothing_yet(&error),
    };
    client.set_nonblocking(false).is_err() || left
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
                let state = watched.state.lock().unwrap();
                let going = |state: &mut Watched| !state.over;
                drop(watched.changed.wait_timeout_while(state, tick, going));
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

/// How a port of the gateway stands past its cap, [`CONNECTIONS`].
#[derive(Default)]
struct Busy {
    /// The connections waiting for another to end, the oldest first.
    waiting: Mutex<VecDeque<Waiting>>,
    /// The connections past it being told so.
    refusing: Arc<AtomicUsize>,
    /// Whether this burst past it was logged: until a connection is taken
    /// with at most [`REARM`] open.
    said: AtomicBool,
}

/// A connection waiting its turn.
struct Waiting {
    client: TcpStream,
    peer: SocketAddr,
    since: Instant,
    /// What it sent, as far as it was looked at: where its request begins.
    came: Vec<u8>,
}

impl Waiting {
    /// Whether it left, or sends no more, which is the same here ([`watch`]);
    /// never waiting for it. What it sent hides that, so it is taken and
    /// kept, up to [`web::HEAD_LIMIT`]: one that sent more is taken as there.
    fn left(&mut self) -> bool {
        if self.client.set_nonblocking(true).is_err() {
            return true;
        }
        let mut chunk = [0u8; 4096];
        while self.came.len() < web::HEAD_LIMIT {
            match self.client.read(&mut chunk) {
                Ok(0) => return true,
                Ok(read) => self.came.extend_from_slice(&chunk[..read]),
                Err(error) => return !nothing_yet(&error),
            }
        }
        false
    }
}

impl Busy {
    /// Tell the client of `waiting`, whose turn didn't come, to come back in a
    /// second, on a thread of its own; past [`REFUSING`] of those under
    /// way, close it at once. Only the first of a burst is logged.
    fn refuse(&self, waiting: Waiting) {
        let Waiting { client, came, .. } = waiting;
        if !self.said.swap(true, Ordering::SeqCst) {
            eprintln!(
                "preview gateway: busy, {CONNECTIONS} connections at once and none ended for \
                 those that wait: answering 503 until one ends"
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
                refuse(client, came);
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

/// Answer `client` 503, with `Retry-After: 1`, and close it; one that asks
/// to open a page, as [`turn_away`] does. It has [`LINGER`] to say what it
/// asks for, after what `came` of it already.
fn refuse(mut client: TcpStream, came: Vec<u8>) {
    let _ = client.set_write_timeout(Some(LINGER));
    let why = "the preview gateway is busy: too many connections at once";
    if opens(&target_of(&request_line(&mut client, came))) {
        if see_why(&mut client, Reason::Busy, why).is_ok() {
            finish(&client);
        }
        return;
    }
    let why = json!({ "error": why }).to_string();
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

/// What `client` sends, `came` what arrived of it already, until its
/// request's first line is whole, within [`LINGER`].
fn request_line(client: &mut TcpStream, mut came: Vec<u8>) -> Vec<u8> {
    let until = Instant::now() + LINGER;
    let mut chunk = [0u8; 4096];
    while !came.trim_ascii_start().contains(&b'\n') && came.len() < web::HEAD_LIMIT {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() || client.set_read_timeout(Some(left)).is_err() {
            break;
        }
        match client.read(&mut chunk) {
            Ok(read @ 1..) => came.extend_from_slice(&chunk[..read]),
            _ => break,
        }
    }
    came
}

/// Take `listener`'s connections and serve them in the order they came, at
/// most [`CONNECTIONS`] at once with those of the port's other listener
/// (`open`, `busy`): one more waits its turn for up to [`WAIT`], on no thread
/// of its own, and is let go once it left, looked at every [`WATCH_TICK`] and
/// when its turn comes.
fn accept(
    listener: &Listener,
    gate: &Arc<Gate>,
    stop: &Arc<AtomicBool>,
    open: &Arc<AtomicUsize>,
    busy: &Busy,
    spliced: &Arc<Spliced>,
) {
    let wait = limit("WAIT", WAIT);
    let mut looked = Instant::now();
    while !stop.load(Ordering::SeqCst) {
        let came = listener.0.accept();
        let mut waiting = busy.waiting.lock().unwrap();
        let now = Instant::now();
        let quiet = match came {
            Ok((client, peer)) => {
                waiting.push_back(Waiting {
                    client,
                    peer,
                    since: now,
                    came: Vec::new(),
                });
                None
            }
            Err(error) => Some(error),
        };
        // Only added to under the lock.
        while open.load(Ordering::SeqCst) < CONNECTIONS
            && let Some(mut next) = waiting.pop_front()
        {
            // One that just came is served as ever, having waited for nothing.
            if next.since < now && next.left() {
                continue;
            }
            let Waiting {
                client, peer, came, ..
            } = next;
            let slot = Slot(open.clone());
            busy.taken(open.fetch_add(1, Ordering::SeqCst) + 1);
            if client.set_nonblocking(false).is_err() {
                continue;
            }
            let (gate, stop, spliced) = (gate.clone(), stop.clone(), spliced.clone());
            let _ = std::thread::Builder::new()
                .name("gateway-request".into())
                .spawn(move || {
                    let _slot = slot;
                    serve(client, came, peer, &gate, &stop, &spliced);
                });
        }
        if looked.elapsed() >= WATCH_TICK {
            waiting.retain_mut(|one| !one.left());
            looked = Instant::now();
        }
        if waiting.len() > WAITING
            && let Some(last) = waiting.pop_back()
        {
            busy.refuse(last);
        }
        while busy.refusing.load(Ordering::SeqCst) < REFUSING
            && let Some(late) = waiting.pop_front_if(|one| one.since.elapsed() >= wait)
        {
            busy.refuse(late);
        }
        drop(waiting);
        if let Some(error) = quiet {
            until_one_comes(&listener.0, &error);
        }
    }
}

/// Wait for a connection to `listener`, which had none as `error` says, for
/// [`web::ACCEPT_PAUSE`] at most, and no longer than it takes one to come: the
/// system keeps only 128 not taken yet and refuses the rest, fewer than a page
/// opens at once.
fn until_one_comes(listener: &TcpListener, error: &std::io::Error) {
    #[cfg(unix)]
    if error.kind() == std::io::ErrorKind::WouldBlock {
        use std::os::fd::AsRawFd as _;
        let mut coming = libc::pollfd {
            fd: listener.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let pause = web::ACCEPT_PAUSE.as_millis() as libc::c_int;
        // SAFETY: one initialized pollfd, of a listener open throughout.
        if unsafe { libc::poll(&mut coming, 1, pause) } >= 0 {
            return;
        }
    }
    #[cfg(not(unix))]
    let _ = (listener, error);
    // Any other error would come back at once.
    std::thread::sleep(web::ACCEPT_PAUSE);
}

/// Answer with the status and why, as JSON.
fn failed(stream: &mut TcpStream, (status, why): (u16, String)) {
    let _ = web::reply(stream, status, &json!({"error": why}));
}

/// Answer the request for `target` (as sent) that it isn't served, and why.
/// One that opens a page is sent to another address that says so, never
/// answered at its own: its code may still be good, and every page opened
/// later could read it there in the history they share.
fn turn_away(client: &mut TcpStream, target: &str, (reason, why): Refused) {
    if opens(target) {
        let _ = see_why(client, reason, &why);
    } else {
        failed(client, (reason.status(), why));
    }
}

/// Whether `target`, as sent, opens a page and says anything of it: whatever
/// that is, it may hold a code, under another name or beside what can't be
/// read.
fn opens(target: &str) -> bool {
    target
        .split_once('?')
        .is_some_and(|(path, _)| web::decode(path).as_deref() == Some(OPEN))
}

/// The target of the request that begins `came`, as sent; as much of it as
/// came.
fn target_of(came: &[u8]) -> String {
    let line = came.trim_ascii_start().split(|byte| *byte == b'\n').next();
    let target = line.and_then(|line| line.split(|byte| *byte == b' ').nth(1));
    String::from_utf8_lossy(target.unwrap_or_default()).into_owned()
}

/// 303 to the page that says `reason`, with `why` in detail for who doesn't
/// follow it.
fn see_why(stream: &mut impl Write, reason: Reason, why: &str) -> std::io::Result<()> {
    let why = json!({ "error": why }).to_string();
    let head = format!(
        "HTTP/1.1 303 See Other\r\nLocation: {REFUSED}{}\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\n\
         Referrer-Policy: no-referrer\r\nCache-Control: no-store\r\n\
         Connection: close\r\n\r\n{why}",
        reason.code(),
        why.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.flush()
}

/// What a request leaves its connection to.
enum Next {
    /// Read the next request on it: what came of that already.
    Keep(Vec<u8>),
    /// Close it; the thread still sending a request's body, if any.
    Close(Option<JoinHandle<()>>),
}

/// Answer the requests on `client`, `came` what arrived of the first
/// already, one after another while each lets it
/// stay open, each checked as the first was; then close it.
fn serve(
    mut client: TcpStream,
    mut came: Vec<u8>,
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
        let mut first = true;
        sending = loop {
            let asked = match next_request(&mut client, &mut came, first) {
                Ok(asked) => asked,
                Err(Some((status, why))) => {
                    let reason = match status {
                        408 => Reason::Late,
                        431 => Reason::TooLong,
                        _ => Reason::Request,
                    };
                    turn_away(&mut client, &target_of(&came), (reason, why));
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

/// The next request on `client`, `came` what arrived of it already, and then
/// what did when it can't be read. The first comes whole within phone
/// access's read deadline; a later one begins within [`KEEP_IDLE`], then
/// has as long. The status and why it can't be read; none when a later one
/// never began (the connection idle, closed or cut).
fn next_request(
    client: &mut TcpStream,
    came: &mut Vec<u8>,
    first: bool,
) -> Result<Asked, Option<(u16, String)>> {
    let mut idle = !first && came.is_empty();
    let mut deadline = Instant::now() + if idle { KEEP_IDLE } else { web::READ_DEADLINE };
    let late = || (408, "the request took too long".to_string());
    let mut chunk = [0u8; 4096];
    loop {
        if !came.is_empty()
            && let Some((length, request)) = web::parse_head(came).map_err(Some)?
        {
            let rest = came.split_off(length);
            let persistent = persistent(came, &request);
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
    if let Err(why) = gate.door.admit(peer.ip(), request) {
        eprintln!(
            "preview gateway: refused {} {}: {}",
            web::for_log(&request.method),
            web::for_log(&request.path),
            web::for_log(&why)
        );
        turn_away(client, &request.target, (Reason::NotLetIn, why));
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
        turn_away(client, &request.target, (Reason::Request, why));
        return Next::Close(None);
    }
    match request.path.strip_prefix(RESERVED) {
        // Its own but for repeated slashes, which others read as one.
        None if request
            .path
            .trim_start_matches('/')
            .strip_prefix("__gentle")
            .is_some_and(|rest| rest.starts_with('/')) =>
        {
            failed(client, (404, "not found".into()));
        }
        None => return proxy(client, request, rest, persistent, gate, stop, spliced),
        // A page's goes on as sent: only its own need it read.
        Some(_) if request.undecoded => {
            turn_away(
                client,
                &request.target,
                (Reason::Request, web::BAD_TARGET.into()),
            );
        }
        Some(_) if request.method != "GET" => {
            let why = "that method is not served there".to_string();
            turn_away(client, &request.target, (Reason::Method, why));
        }
        Some("health") => {
            let _ = web::reply(client, 200, &json!({"ok": true}));
        }
        Some("open") => match open(request, gate) {
            Ok(opened) => {
                let secure = gate.scheme(request) == "https";
                let _ = go_on(client, &opened, gate.port, &gate.key, secure);
            }
            Err(refused) => turn_away(client, &request.target, refused),
        },
        Some(_)
            if let Some(reason) = request.path.strip_prefix(REFUSED).and_then(Reason::named) =>
        {
            let (_, status, text) = reason.said();
            let kind = "text/plain; charset=utf-8";
            let _ = web::send(client, status, kind, text.as_bytes(), true);
        }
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

/// What a link opens.
struct Opened {
    target: Target,
    path: String,
    /// The browser may keep what another page stored at this address.
    clear: bool,
}

/// `GET /__gentle/open`: the preview its code's link chooses and where to go
/// on it ([`Links::open`]), its port checked as it stands now. The address is
/// that page's from then on; a link spent or late only takes the browser to
/// the page while it still is.
fn open(request: &Request, gate: &Gate) -> Result<Opened, Refused> {
    if from_elsewhere(request) {
        return Err((Reason::Elsewhere, NOT_ITS_OWN.to_string()));
    }
    let has = gate
        .keyed(request)
        .then(|| Target::of(request, gate.port, &gate.key))
        .flatten();
    let not_found = || (Reason::Code, "not found".to_string());
    let code = request.query("code").ok_or_else(not_found)?;
    // One step for who makes a link meanwhile ([`Gate::link`]), or it could be
    // given this address. [`Gate::own`] never waits for the book.
    let mut book = gate.book.lock().unwrap();
    let link = book.links.open(code, gate.port, now(), has.as_ref());
    let (target, path, opens) = link.ok_or_else(not_found)?;
    gate.previewable(&target)?;
    if !opens && book.pages.get(gate.port) != Some(&target) {
        return Err(not_found());
    }
    let changed = book.pages.put(gate.port, &target);
    Ok(Opened {
        // Without the cookies of this same page (those of the session go
        // first), what is stored there may be another's.
        clear: changed || has.as_ref() != Some(&target),
        target,
        path,
    })
}

/// Whether `path` stays on the preview as a redirect's `Location`: absolute,
/// not another host's (`//host`, `/\host`), and one line.
fn on_the_preview(path: &str) -> bool {
    path.starts_with('/')
        && !path.starts_with("//")
        && !path.starts_with("/\\")
        && !path.chars().any(char::is_control)
}

/// Take the browser to the path of what was `opened` at `listener`, its
/// target kept in [`COOKIE`] and the gateway's `key` in [`KEY_COOKIE`], sent
/// back only over HTTPS when `secure`: with a 303, or, when what another page
/// stored there is to be cleared (but the cookies: those are the whole
/// host's), with a page that goes on at once, taking its own place in the
/// history, since WebKit clears nothing on a redirect.
fn go_on(
    stream: &mut impl Write,
    opened: &Opened,
    listener: u16,
    key: &str,
    secure: bool,
) -> std::io::Result<()> {
    let secure = if secure { "; Secure" } else { "" };
    let (first, page) = if opened.clear {
        let path = opened
            .path
            .replace('&', "&amp;")
            .replace('"', "&quot;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        (
            "200 OK\r\nClear-Site-Data: \"storage\"\r\nContent-Type: text/html; charset=utf-8"
                .to_string(),
            format!("<!doctype html><meta http-equiv=\"refresh\" content=\"0;url={path}\">"),
        )
    } else {
        let to = format!("303 See Other\r\nLocation: {}", opened.path);
        (to, String::new())
    };
    let answer = format!(
        "HTTP/1.1 {first}\r\n\
         Set-Cookie: {}={}; Path=/; HttpOnly; SameSite=Lax\r\n\
         Set-Cookie: {KEY_COOKIE}={key}; Path=/; HttpOnly; SameSite=Lax{secure}\r\n\
         Referrer-Policy: no-referrer\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}",
        cookie_name(listener),
        opened.target.cookie(listener, key),
        page.len()
    );
    stream.write_all(answer.as_bytes())?;
    stream.flush()
}

/// Why what another origin's page asks for isn't served.
const NOT_ITS_OWN: &str = "the gateway answers only its own pages";

/// Whether `request`'s header `name` says `wanted`.
fn says(request: &Request, name: &str, wanted: &str) -> bool {
    let said = request.header(name);
    said.is_some_and(|said| said.trim().eq_ignore_ascii_case(wanted))
}

/// Whether the browser says (`Sec-Fetch-*`) that a page of another origin made
/// `request`, but for a whole page opened from there; or that it loads it
/// before anyone opens it (`Sec-Purpose`: a prefetch, a prerender) and not
/// from the gateway's own page: Chromium says `none` of another origin's.
fn from_elsewhere(request: &Request) -> bool {
    let site = |site| says(request, "sec-fetch-site", site);
    let whole =
        says(request, "sec-fetch-mode", "navigate") && says(request, "sec-fetch-dest", "document");
    let ahead = request.header("sec-purpose").is_some();
    (site("same-site") || site("cross-site")) && !whole || ahead && !site("same-origin")
}

/// Whether `request`, when it names an `Origin`, comes from a page of the
/// gateway itself as the browser sees it: `scheme` ([`Gate::scheme`]) and
/// its `Host`; or `null`, which a page that hides its address
/// (`Referrer-Policy: no-referrer`) sends of its own forms too, when the
/// browser says it is the same origin: a sandboxed frame's never is. Nor from
/// a page of another origin, which another listener's is, on the same site
/// ([`from_elsewhere`]).
fn same_origin(request: &Request, scheme: &str) -> Result<(), String> {
    let refused = || Err(NOT_ITS_OWN.to_string());
    if from_elsewhere(request) {
        return refused();
    }
    let Some(origin) = request.header("origin") else {
        return Ok(());
    };
    let host = request.header("host").unwrap_or_default().trim();
    let hidden = origin.trim() == "null" && says(request, "sec-fetch-site", "same-origin");
    if hidden
        || !host.is_empty()
            && origin
                .trim()
                .eq_ignore_ascii_case(&format!("{scheme}://{host}"))
    {
        Ok(())
    } else {
        refused()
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
    if let Err(why) = same_origin(request, &gate.scheme(request)) {
        failed(client, (403, why));
        return Next::Close(None);
    }
    if !gate.keyed(request) {
        failed(client, (404, "not found".into()));
        return Next::Close(None);
    }
    let target = Target::of(request, gate.port, &gate.key);
    if let Some(target) = &target
        && let Err((reason, why)) = gate.previewable(target)
    {
        failed(client, (reason.status(), why));
        return Next::Close(None);
    }
    // Not a page this address no longer has: another took it since.
    let has = |target: &Target| gate.book.lock().unwrap().pages.get(gate.port) == Some(target);
    let Some(target) = target.filter(has) else {
        let _ = web::send(
            client,
            409,
            "text/plain; charset=utf-8",
            b"No page is chosen here: open its link again.",
            true,
        );
        return Next::Close(None);
    };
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
    // Given up while it waited its turn: a cancelled POST must not arrive late.
    if gone(client) {
        return Next::Close(None);
    }
    let mut writer = match gate.reach(&target, &|| gone(client)) {
        Ok(writer) => writer,
        // Nobody to tell.
        Err(NoStream::Gone) => return Next::Close(None),
        Err(why) => {
            let (reason, why) = no_stream(&target, why);
            failed(client, (reason.status(), why));
            return Next::Close(None);
        }
    };
    let (reader, cutter) = match (writer.try_clone(), writer.try_clone()) {
        (Ok(reader), Ok(cutter)) => (reader, cutter),
        (Err(error), _) | (_, Err(error)) => {
            let why = format!("could not use the connection: {error}");
            failed(client, (502, why));
            return Next::Close(None);
        }
    };
    let cut: Cut = Arc::new(move || cutter.end());
    // Cut however this ends, a body still being sent too.
    let _cutting = Cutting(cut.clone());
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
    let head = forward_head(request, target.port, gate.door.identity_header());
    if writer.write_all(head.as_bytes()).is_err() {
        let why = format!("{target} closed the connection");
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
    let relayed = relay(
        client,
        &mut answers,
        request,
        target.port,
        upgrade,
        &keep,
        &mut || {
            watched.answered();
        },
    );
    // Before anything else reads from the client.
    watched.over();
    match relayed {
        Ok(Relayed::Upgraded) => {
            if let Some(mut writer) = writer
                && writer.write_all(&rest).is_ok()
            {
                splice(client, answers.stream, writer, &cut);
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
                        "{target} did not begin its answer within {}",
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

/// Pass the dev server's answer to `request`, from `answers`, on to
/// `client`: interim answers (1xx) as they came, then the final one, as the
/// preview on `port` gives it ([`AnswerHead::for_preview`]), with its body by
/// its framing; or its 101, when `upgrade`. `keep`, asked once the
/// final head came: the connection may carry another request after it,
/// which it does (`Answered(true)`,
/// without `Connection: close`) when the dev server answers in HTTP/1.1 and
/// its framing tells where the answer ends; else `Connection: close`. `began`
/// once the final answer's head (or 101) came. Failing, why, while nothing
/// of that one was passed on yet.
fn relay(
    client: &mut impl Write,
    answers: &mut Incoming<impl Read>,
    request: &Request,
    port: u16,
    upgrade: bool,
    keep: &dyn Fn() -> bool,
    began: &mut dyn FnMut(),
) -> Result<Relayed, Option<String>> {
    loop {
        let mut head = answers.answer_head().map_err(Some)?;
        if (head.status == 101 && upgrade) || !(100..200).contains(&head.status) {
            began();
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
        let kept = body != Body::ToClose && head.line.starts_with(b"HTTP/1.1 ") && keep();
        client.write_all(&head.passed(kept)).map_err(|_| None)?;
        answers.copy_body(body, client).map_err(|_| None)?;
        let _ = client.flush();
        return Ok(Relayed::Answered(kept));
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
    /// ([`named_by_connection`]) and those that act beyond its page
    /// ([`beyond_its_page`]).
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
                .filter(|(name, value)| {
                    let name = name.to_ascii_lowercase();
                    !named.contains(&name) && !beyond_its_page(&name, value)
                })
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
        if !kept {
            head.extend_from_slice(b"Connection: close\r\n");
        }
        head.extend_from_slice(b"\r\n");
        head
    }
}

/// Whether an answer's header `name` (lowercase) with `value` acts on the
/// other previews or the gateway: [`ORIGIN_WIDE`], or it sets one of the
/// gateway's own cookies, which would shut the browser out.
fn beyond_its_page(name: &str, value: &[u8]) -> bool {
    let pair = value.split(|byte| *byte == b';').next();
    let pair = pair.unwrap_or_default().trim_ascii();
    // One without a name (`=value`) is sent back as its value alone, which
    // may read as another's name and value.
    let pair = pair.strip_prefix(b"=").unwrap_or(pair);
    let cookie = pair.split(|byte| *byte == b'=').next();
    let cookie = cookie.unwrap_or_default().trim_ascii();
    ORIGIN_WIDE.contains(&name) || (name == "set-cookie" && is_own_cookie(cookie))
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
pub fn connect(port: u16) -> Option<TcpStream> {
    [
        SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
        SocketAddr::from((Ipv6Addr::LOCALHOST, port)),
    ]
    .iter()
    .find_map(|address| TcpStream::connect_timeout(address, CONNECT_DEADLINE).ok())
}

/// That nothing answers on this machine's `port`.
pub fn no_answer(port: u16) -> String {
    format!("nothing answers on {}", here(port))
}

/// This machine's `port`.
fn here(port: u16) -> Target {
    Target {
        machine: THIS.into(),
        port,
    }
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
/// whatever its value. One registered at the gateway's root would see and
/// answer every request of its origin, `/__gentle/open` too.
fn fetches_service_worker(request: &Request) -> bool {
    request
        .headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("service-worker"))
}

/// `request`'s head as the dev server on `port` gets it: as if made on this
/// machine, without what only the gateway reads (its cookies, the key's
/// too, and `identity`, the header that names who signed in), what else the
/// owner's proxy says of them behind one ([`PROXY_HEADERS`]), what says it
/// came from elsewhere (its public host would contradict `Host` and `Origin`),
/// what a `GET` or `HEAD` asks about an answer the browser stored, perhaps
/// another preview's, nor what its `Connection` names ([`named_by_connection`]).
fn forward_head(request: &Request, port: u16, identity: Option<&str>) -> String {
    let upgrade = upgrades(request);
    let named = named_by_connection(fields(request), upgrade);
    // Else they are the page's own.
    let behind_proxy = identity.is_some();
    // Of any other method, they say when to write.
    let reads = matches!(request.method.as_str(), "GET" | "HEAD");
    let mut head = format!("{} {} HTTP/1.1\r\n", request.method, request.target);
    for (name, value) in &request.headers {
        let lower = name.to_ascii_lowercase();
        if behind_proxy
            && (PROXY_HEADERS.contains(&lower.as_str())
                || PROXY_HEADER_STARTS.iter().any(|own| lower.starts_with(own)))
        {
            continue;
        }
        if named.contains(&lower) || identity.is_some_and(|own| own.eq_ignore_ascii_case(name)) {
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
                        let name = name.trim();
                        let proxys = behind_proxy
                            && PROXY_COOKIE_STARTS.iter().any(|own| name.starts_with(own));
                        !pair.is_empty() && !proxys && !is_own_cookie(name.as_bytes())
                    })
                    .collect::<Vec<_>>();
                if kept.is_empty() {
                    continue;
                }
                kept.join("; ")
            }
            "connection" | "keep-alive" | "proxy-connection" if !upgrade => continue,
            "forwarded" => continue,
            "if-none-match" | "if-modified-since" if reads => continue,
            proxy if proxy.starts_with("tailscale-") || proxy.starts_with("x-forwarded-") => {
                continue;
            }
            _ => value.clone(),
        };
        head.push_str(&format!("{name}: {value}\r\n"));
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
fn splice(client: &TcpStream, mut from_upstream: Upstream, mut to_upstream: Upstream, cut: &Cut) {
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
            // The client said all it will: the dev server may answer still.
            to_upstream.shutdown(Shutdown::Write);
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
             Origin: https://box.tail1.ts.net:8443\r\nCookie: a=1; __gentle_target_47474=this:5173\r\n\
             cookie: __gentle_target_47474=x:1; __gentle_key=k\r\nConnection: keep-alive\r\nKeep-Alive: 5\r\n\
             Accept: text/html\r\nAccept-Encoding: gzip\r\n\r\n",
        );
        assert_eq!(
            forward_head(&plain, 5173, None),
            "GET /a%20b?x=%2F HTTP/1.1\r\nhost: localhost:5173\r\n\
             X-Forward: kept\r\nIf-Match: \"b\"\r\n\
             Origin: http://localhost:5173\r\nCookie: a=1\r\nAccept: text/html\r\n\
             Accept-Encoding: gzip\r\nConnection: close\r\n\r\n"
        );
        let upgrade = request(
            "GET /hmr HTTP/1.1\r\nHost: localhost:47474\r\nConnection: keep-alive, Upgrade\r\n\
             Upgrade: websocket\r\n\r\n",
        );
        assert!(upgrades(&upgrade));
        assert_eq!(
            forward_head(&upgrade, 3000, None),
            "GET /hmr HTTP/1.1\r\nHost: localhost:3000\r\n\
             Connection: keep-alive, Upgrade\r\nUpgrade: websocket\r\n\r\n"
        );
        // Several Connection fields say what one would.
        let upgrade = request(
            "GET /hmr HTTP/1.1\r\nHost: localhost:47474\r\nConnection: keep-alive\r\n\
             Upgrade: websocket\r\nconnection: UPGRADE\r\n\r\n",
        );
        assert!(upgrades(&upgrade));
        assert_eq!(
            forward_head(&upgrade, 3000, None),
            "GET /hmr HTTP/1.1\r\nHost: localhost:3000\r\nConnection: keep-alive\r\n\
             Upgrade: websocket\r\nconnection: UPGRADE\r\n\r\n"
        );
        // An Upgrade the connection doesn't ask for is no upgrade.
        assert!(!upgrades(&request(
            "GET / HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\n\r\n"
        )));
    }

    /// Only behind the owner's proxy is a header or a cookie with a proxy's
    /// name that proxy's: else it is the page's own, and stays; as do names
    /// that only look like them.
    #[test]
    fn a_proxys_credentials_are_dropped_only_behind_one() {
        let sent = request(
            "GET / HTTP/1.1\r\nHost: x\r\nX-Me: me\r\nCF-Access-Jwt-Assertion: j\r\n\
             Remote-User: me\r\nRemote-Username: kept\r\nX-Auth-Request-Email: me\r\n\
             X-Auth: kept\r\nAuthorization: Bearer page\r\n\
             Cookie: CF_Authorization=j; a=1; _oauth2_proxy_1=s; cf_authorization=kept\r\n\r\n",
        );
        assert_eq!(
            forward_head(&sent, 80, Some("x-me")),
            "GET / HTTP/1.1\r\nHost: localhost:80\r\nRemote-Username: kept\r\n\
             X-Auth: kept\r\nAuthorization: Bearer page\r\n\
             Cookie: a=1; cf_authorization=kept\r\nConnection: close\r\n\r\n"
        );
        assert_eq!(
            forward_head(&sent, 80, None),
            "GET / HTTP/1.1\r\nHost: localhost:80\r\nX-Me: me\r\n\
             CF-Access-Jwt-Assertion: j\r\nRemote-User: me\r\nRemote-Username: kept\r\n\
             X-Auth-Request-Email: me\r\nX-Auth: kept\r\nAuthorization: Bearer page\r\n\
             Cookie: CF_Authorization=j; a=1; _oauth2_proxy_1=s; cf_authorization=kept\r\n\
             Connection: close\r\n\r\n"
        );
    }

    /// `named` (`<machine>:<port>`) signed at 47474 with [`KEY`], computed
    /// here apart from [`Target::cookie`]: HMAC-SHA256 keyed by the key's
    /// text, in lowercase hex, after a `:`.
    fn signed(named: &str) -> String {
        let key = hmac::Key::new(hmac::HMAC_SHA256, KEY.as_bytes());
        let signature = hmac::sign(&key, format!("47474:{named}").as_bytes());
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
        let of = |cookies: &str| {
            Target::of(
                &request(&format!("GET / HTTP/1.1\r\n{cookies}\r\n")),
                47474,
                KEY,
            )
        };
        let this = Target {
            machine: "this".into(),
            port: 5173,
        };
        // HMAC-SHA256 of `47474:this:5173` keyed by KEY's text, as any HMAC tool
        // computes it.
        let signature = "10eef083b31c51231018235f50ce156709372567955b96007e527a4ac60fa8bd";
        assert_eq!(this.cookie(47474, KEY), format!("this:5173:{signature}"));
        assert_eq!(this.cookie(47474, KEY), signed("this:5173"));
        assert_eq!(
            of(&format!(
                "Cookie: a=1;__gentle_target_47474=this:5173:{signature} ; b=2\r\n"
            )),
            Some(this.clone())
        );
        assert_eq!(
            of(&format!(
                "Cookie: a=1\r\ncookie: __gentle_target_47474=this:5173:{signature}\r\n"
            )),
            Some(this.clone())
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
            this.cookie(47474, &other_key),
        ];
        for forged in &tampered {
            assert_eq!(
                of(&format!("Cookie: __gentle_target_47474={forged}\r\n")),
                None,
                "{forged}"
            );
        }
        // Only forged ones, however many: none.
        assert_eq!(
            of(&format!(
                "Cookie: __gentle_target_47474={}\r\n",
                tampered.join("; __gentle_target_47474=")
            )),
            None
        );
        // A forged one first (a page's own, for a path of its own, which the
        // browser sends first) is skipped: the first signed one wins.
        let other = Target {
            machine: "this".into(),
            port: 3000,
        };
        for forged in &tampered {
            assert_eq!(
                of(&format!(
                    "Cookie: __gentle_target_47474={forged}; __gentle_target_47474={}\r\n",
                    this.cookie(47474, KEY)
                )),
                Some(this.clone()),
                "{forged}"
            );
            assert_eq!(
                of(&format!(
                    "Cookie: __gentle_target_47474={forged}\r\nCookie: __gentle_target_47474={}\r\n",
                    this.cookie(47474, KEY)
                )),
                Some(this.clone()),
                "{forged}"
            );
        }
        assert_eq!(
            of(&format!(
                "Cookie: __gentle_target_47474={}; __gentle_target_47474={}\r\n",
                other.cookie(47474, KEY),
                this.cookie(47474, KEY)
            )),
            Some(other)
        );

        // None, or signed but naming no port.
        for none in [
            String::new(),
            "Cookie: a=1\r\n".into(),
            format!("Cookie: __gentle_target_47474={}\r\n", signed("this")),
            format!("Cookie: __gentle_target_47474={}\r\n", signed("this:x")),
            format!("Cookie: __gentle_target_47474={}\r\n", signed("this:70000")),
            format!(
                "Cookie: x__gentle_target_47474={}\r\n",
                this.cookie(47474, KEY)
            ),
        ] {
            assert_eq!(of(&none), None, "{none}");
        }
    }

    /// A machine's id is any text: whatever it holds, it is one cookie's
    /// value, which names that machine and no other.
    #[test]
    fn a_machines_id_is_whole_in_its_cookie_whatever_it_holds() {
        for (machine, named) in [
            ("ssh://me@box:22", "ssh%3A%2F%2Fme%40box%3A22"),
            ("a;b=c, d", "a%3Bb%3Dc%2C%20d"),
            ("SHA256:a+b/c%41", "SHA256%3Aa%2Bb%2Fc%2541"),
            ("caf\u{e9}\r\n\"\\", "caf%C3%A9%0D%0A%22%5C"),
        ] {
            let target = Target {
                machine: machine.into(),
                port: 5173,
            };
            let cookie = target.cookie(47474, KEY);
            assert_eq!(cookie, signed(&format!("{named}:5173")));
            let sent = format!("GET / HTTP/1.1\r\nCookie: __gentle_target_47474={cookie}\r\n\r\n");
            assert_eq!(Target::of(&request(&sent), 47474, KEY), Some(target));
        }
    }

    /// Other machines are those of the hub there is when asked, another one
    /// or none; this one's pages are there all the same, and with no hub no
    /// page loses its address.
    #[test]
    fn other_machines_are_those_of_the_hub_now() {
        let of = |machine: &str| Target {
            machine: machine.into(),
            port: 47472,
        };
        // Not a tailnet address: never dialed.
        let hub = |id: &str| {
            let entry = json!({"name": "box", "host": "127.0.0.1", "port": 1, "fingerprint": id});
            let dir = std::env::temp_dir().join(format!("gsh-now-{}", std::process::id()));
            Hub::start(crate::paths::Paths::in_dir(&dir), "test".into(), &[entry])
        };
        let (one, two) = (hub("tailscale://one"), hub("tailscale://two"));
        let now = Arc::new(Mutex::new(None));
        let asked = now.clone();
        let gate = Gate {
            machines: Arc::new(Box::new(move || asked.lock().unwrap().clone())),
            ..gate()
        };
        let why = |machine: &str| {
            gate.previewable(&of(machine))
                .err()
                .map(|(reason, _)| reason)
        };
        let mut kept = Vec::new();
        for (hub, at_one, at_two) in [
            (Some(&one), None, Some(Reason::Machine)),
            (None, Some(Reason::OutOfReach), Some(Reason::OutOfReach)),
            (Some(&two), Some(Reason::Machine), None),
        ] {
            *now.lock().unwrap() = hub.cloned();
            if hub.is_some_and(|hub| Arc::ptr_eq(hub, &one)) {
                let mut book = gate.book.lock().unwrap();
                book.pages.put(47474, &here(5173));
                book.pages.put(47475, &of("tailscale://one"));
            }
            assert_eq!(
                (why("tailscale://one"), why("tailscale://two")),
                (at_one, at_two)
            );
            assert!(gate.opens(5173));
            // A port of this machine's own says nothing of another's.
            assert_eq!(why(THIS), Some(Reason::PhoneAccess));
            gate.drop_unlisted();
            let book = gate.book.lock().unwrap();
            kept.push([47474, 47475].map(|listener| book.pages.get(listener).is_some()));
        }
        assert_eq!(kept, [[true, true], [true, true], [true, false]]);
        one.stop();
        two.stop();
    }

    /// Each way another machine's page isn't reached has the reason, and the
    /// words, of what to do about it, whatever that machine said escaped.
    #[test]
    fn each_way_a_machine_is_not_reached_is_told_apart() {
        let target = Target {
            machine: "ssh://me@box\n".into(),
            port: 5173,
        };
        let odd = || "a\u{1b}[2J".to_string();
        let box_ = "ssh://me@box\\n";
        for (why, reason, said) in [
            (
                NoStream::Unknown,
                Reason::Machine,
                "there is no machine BOX",
            ),
            (
                NoStream::Paired,
                Reason::Paired,
                "add it by SSH or Tailscale",
            ),
            (
                NoStream::OutOfReach(odd()),
                Reason::OutOfReach,
                "BOX can't be reached: a\\u{1b}[2J",
            ),
            (NoStream::TooOld, Reason::TooOld, "of BOX is too old"),
            (
                NoStream::OwnPort {
                    code: odd(),
                    why: odd(),
                },
                Reason::OwnPort,
                "BOX refused it: a\\u{1b}[2J",
            ),
            (
                NoStream::NoAnswer,
                Reason::NoAnswer,
                "nothing answers on port 5173 of BOX",
            ),
            (
                NoStream::Refused(odd()),
                Reason::OutOfReach,
                "BOX refused it: a\\u{1b}[2J",
            ),
            (
                NoStream::Busy("128 wait".into()),
                Reason::Busy,
                "too many connections to BOX are open: 128 wait",
            ),
            (NoStream::Gone, Reason::OutOfReach, "did not answer in time"),
        ] {
            let (told, words) = no_stream(&target, why);
            assert_eq!(told, reason, "{words}");
            let said = said.replace("BOX", box_);
            assert!(words.contains(&said), "{words} for {said}");
            assert!(!words.contains(char::is_control), "{words:?}");
        }
    }

    fn gate() -> Gate {
        Gate {
            port: 47474,
            ports: vec![47474, 47475, 47476, 47477],
            phone: 47472,
            own: Arc::new(Box::new(|_| None)),
            machines: Arc::new(Box::new(|| None)),
            door: Door::new(true, WebProxy::default()),
            key: KEY.into(),
            book: Arc::new(Mutex::new(Book {
                pages: Pages::load(Path::new("/nonexistent"), WebProxy::default().identity()),
                links: Links::default(),
            })),
            answer_deadline: ANSWER_DEADLINE,
            body_idle: BODY_IDLE,
        }
    }

    const KEY: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    /// The pages found on this machine are only those a link can open.
    #[test]
    fn only_a_port_no_service_of_this_machine_has_opens() {
        let gate = Gate {
            own: Arc::new(Box::new(|port| {
                (port == 47471).then(|| (Reason::Tailnet, "for the tailnet".into()))
            })),
            ..gate()
        };
        let opens = [0, 47471, 47472, 47474, 47477, 47478, 5173].map(|port| gate.opens(port));
        assert_eq!(opens, [false, false, false, false, false, true, true]);
    }

    /// A link opens once, until its minute ends, and then only for who has
    /// its target already; making more than are kept forgets the oldest.
    #[test]
    fn a_link_opens_once_within_its_minute_and_the_oldest_is_forgotten() {
        let target = |port| Target {
            machine: "this".into(),
            port,
        };
        let links = std::cell::RefCell::new(Links::default());
        let open = |code: &str, now, has: Option<&Target>| {
            let opened = links.borrow_mut().open(code, 47474, now, has);
            opened.map(|(target, path, _)| (target, path))
        };
        let now = super::now();
        let make = |path: &str| {
            let mut links = links.borrow_mut();
            links.make(47474, target(5173), path, now).unwrap()
        };
        let page = |path: &str| Some((target(5173), path.to_string()));

        let once = make("/a");
        assert_eq!(open(&once[..63], now, None), None);
        assert_eq!(open(&once, now, Some(&target(3000))), page("/a"));
        assert_eq!(open(&once, now, None), None);
        assert_eq!(open(&once, now, Some(&target(3000))), None);
        assert_eq!(open(&once, now, Some(&target(5173))), page("/a"));

        let (last, late) = (make("/b"), make("/c"));
        let minute = Duration::from_secs(60);
        let end = (now.0 + minute, now.1 + minute);
        let tick = Duration::from_millis(1);
        let before = (end.0 - tick, end.1 - tick);
        assert_eq!(open(&last, before, None), page("/b"));
        assert_eq!(open(&late, end, None), None);
        assert_eq!(open(&late, end, Some(&target(5173))), page("/c"));

        // Asleep, only the time of day goes on.
        assert_eq!(open(&make("/e"), (now.0, end.1), None), None);
        // Set back, it doesn't make the link last longer, nor end sooner.
        let back = now.1 - minute;
        assert_eq!(open(&make("/f"), (end.0, back), None), None);
        assert_eq!(open(&make("/g"), (before.0, back), None), page("/g"));

        let made: Vec<String> = (0..65).map(|_| make("/d")).collect();
        assert_eq!(open(&made[0], now, Some(&target(5173))), None);
        for code in &made[1..] {
            assert_eq!(open(code, now, None), page("/d"));
        }
    }

    /// While a link opens, its port still looked at, its address is free for
    /// no link made meanwhile.
    #[test]
    fn an_address_is_given_to_no_other_page_while_its_link_opens() {
        let page = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let other = page.local_addr().unwrap().port();
        let (looked, looking) = mpsc::channel();
        let (go, wait) = mpsc::channel::<()>();
        let wait = Mutex::new(wait);
        let mut gate = gate();
        // As a slow look at the port the link opens.
        gate.own = Arc::new(Box::new(move |port| {
            if port == 5173 {
                looked.send(()).unwrap();
                wait.lock().unwrap().recv().unwrap();
            }
            None
        }));
        let of = |port| Target {
            machine: THIS.into(),
            port,
        };
        let code = {
            let links = &mut gate.book.lock().unwrap().links;
            links.make(47474, of(5173), "/", now()).unwrap()
        };
        let published = vec![
            (47474, "https://a".to_string()),
            (47475, "https://b".into()),
        ];
        std::thread::scope(|scope| {
            let opening = scope.spawn(|| {
                let asked = format!("GET {OPEN}?code={code} HTTP/1.1\r\n\r\n");
                open(&request(&asked), &gate).is_ok()
            });
            looking.recv().unwrap();
            let making = scope.spawn(|| {
                gate.link(THIS, other, "/", None, || Ok(published))
                    .ok()
                    .unwrap()
            });
            // Time to take the address, if it could.
            std::thread::sleep(Duration::from_millis(300));
            go.send(()).unwrap();
            assert!(opening.join().unwrap());
            let link = making.join().unwrap();
            assert!(link.starts_with("https://b/"), "{link}");
        });
        assert_eq!(gate.book.lock().unwrap().pages.get(47474), Some(&of(5173)));
    }

    /// Every reason has a name of its own, which finds it back, and a page
    /// that says it, with its status.
    #[test]
    fn every_reason_has_its_own_name_and_page() {
        // None left out of ALL: `Stopping` is the last one.
        assert_eq!(Reason::ALL.len(), Reason::Stopping as usize + 1);
        let gate = gate();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        for (at, reason) in Reason::ALL.into_iter().enumerate() {
            assert_eq!(reason as usize, at, "{reason:?}");
            // Two with the same name would find only the first.
            assert_eq!(Reason::named(reason.code()), Some(reason));
            let mut near = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            let (far, peer) = listener.accept().unwrap();
            let asked = format!(
                "GET {REFUSED}{} HTTP/1.1\r\nHost: localhost\r\n\r\n",
                reason.code()
            );
            near.write_all(asked.as_bytes()).unwrap();
            near.shutdown(Shutdown::Write).unwrap();
            serve(
                far,
                Vec::new(),
                peer,
                &gate,
                &AtomicBool::new(false),
                &Spliced::default(),
            );
            let mut answer = String::new();
            near.read_to_string(&mut answer).unwrap();
            let (_, status, text) = reason.said();
            assert!(
                answer.starts_with(&format!("HTTP/1.1 {status} ")),
                "{answer}"
            );
            assert!(answer.ends_with(&format!("\r\n\r\n{text}")), "{answer}");
        }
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

    /// One that waits its turn is there while its connection is, whether it
    /// sent nothing, something or more than is kept, and what it sent is all
    /// still to be read; it left once that is closed, or reset, whatever it
    /// sent before.
    #[test]
    fn one_that_waits_is_there_until_it_leaves_and_loses_nothing_it_sent() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let pair = || {
            let near = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            let (client, peer) = listener.accept().unwrap();
            let waiting = Waiting {
                client,
                peer,
                since: Instant::now(),
                came: Vec::new(),
            };
            (near, waiting)
        };
        let until = |what: &str, done: &mut dyn FnMut() -> bool| {
            let until = Instant::now() + Duration::from_secs(10);
            while !done() {
                assert!(Instant::now() < until, "{what}");
                std::thread::sleep(Duration::from_millis(5));
            }
        };

        let (mut near, mut waiting) = pair();
        assert!(!waiting.left(), "it sent nothing yet");
        let sent: Vec<u8> = (0..40_000u32).map(|at| at as u8).collect();
        near.write_all(&sent).unwrap();
        until("what it sent is taken", &mut || {
            assert!(!waiting.left());
            waiting.came.len() >= web::HEAD_LIMIT
        });
        let mut all = std::mem::take(&mut waiting.came);
        assert!(all.len() < web::HEAD_LIMIT + 4096, "{}", all.len());
        waiting.client.set_nonblocking(false).unwrap();
        let deadline = Some(Duration::from_secs(10));
        waiting.client.set_read_timeout(deadline).unwrap();
        let mut rest = vec![0; sent.len() - all.len()];
        waiting.client.read_exact(&mut rest).unwrap();
        all.append(&mut rest);
        assert!(all == sent, "not as it was sent");

        for (sends, reset) in [("", false), ("GET", false), ("GET", true)] {
            let (mut near, mut waiting) = pair();
            near.write_all(sends.as_bytes()).unwrap();
            if reset {
                // Closed with something unread, it is reset.
                (&waiting.client).write_all(b"unread").unwrap();
                near.set_read_timeout(deadline).unwrap();
                near.peek(&mut [0]).unwrap();
            }
            drop(near);
            until("it left", &mut || waiting.left());
        }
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
        let (watched, cuts, thread) = watching(far, false, long);
        std::thread::sleep(tick * 3);
        watched.over();
        // Asked of its own handle: on Windows a clone doesn't share it.
        assert!(watched.client.read_timeout().unwrap().is_some());
        thread.join().unwrap();
        drop(near);
        assert_eq!(cut(&cuts, &watched), (0, None));

        // Over with the next request come already: ended at once, not a tick
        // later, with the files it holds.
        let (mut near, far) = pair();
        let watched = Watch::new(far, false);
        near.write_all(b"GET /next HTTP/1.1\r\n\r\n").unwrap();
        std::thread::scope(|scope| {
            let watching = scope.spawn(|| watch(&watched, &|| {}, long, Duration::from_secs(5)));
            std::thread::sleep(tick * 3);
            let over = Instant::now();
            watched.over();
            watching.join().unwrap();
            assert!(over.elapsed() < Duration::from_secs(2), "{over:?}");
        });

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
            let mut began = 0;
            let relayed = relay(
                &mut client,
                &mut incoming,
                &request,
                5173,
                upgrade,
                &|| keep,
                &mut || {
                    began += 1;
                },
            );
            // Once the final head or 101 came, never for a 1xx alone.
            let untold = Err(Some("a body whose length can't be told".into()));
            assert_eq!(
                began,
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

    /// Stopped, or never served, its port is free at once, though a child of
    /// this process still holds a copy of its listeners.
    #[cfg(unix)]
    #[test]
    fn its_port_is_free_at_once_while_a_forked_child_waits_to_exec() {
        let dir = std::env::temp_dir().join(format!("gsg-forked-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let proxy = WebProxy::default();
        // Out of the ports the system hands out, so no one takes it between.
        let port = (0..1000)
            .map(|step| 13_000 + ((std::process::id() + step) % 2_000) as u16)
            .find(|port| {
                bind(*port, &dir, &proxy).is_ok_and(|bound| bound.listeners[0].1.len() == 2)
            })
            .expect("a free port");
        let again = |free: &mut dyn FnMut()| {
            web::while_forked(free, || {
                bind(port, &dir, &proxy)
                    .map(|bound| bound.listeners[0].1.len())
                    .map_err(|error| format!("{error:#}"))
            })
        };
        let mut bound = Some(bind(port, &dir, &proxy).unwrap());
        assert_eq!(again(&mut || drop(bound.take())), Ok(2));
        let mut running = Some(
            bind(port, &dir, &proxy)
                .unwrap()
                .serve(1, true, &proxy, Box::new(|_| None), Box::new(|| None))
                .unwrap(),
        );
        assert_eq!(again(&mut || running.take().unwrap().stop()), Ok(2));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn only_the_gateways_own_pages_name_their_origin() {
        let origin = |headers: &str| {
            let request = request(&format!("GET / HTTP/1.1\r\n{headers}\r\n"));
            same_origin(&request, &gate().scheme(&request))
        };
        assert!(origin("Host: box.ts.net\r\n").is_ok());
        assert!(origin("Host: 127.0.0.1:47474\r\nOrigin: http://127.0.0.1:47474\r\n").is_ok());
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
