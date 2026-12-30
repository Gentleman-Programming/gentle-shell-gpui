//! The preview gateway end to end: a server made host with phone access
//! also serves its gateway on another loopback port, which reverse-proxies
//! the port its `__gentle_target` cookie names on this machine. The
//! "project's dev server" is a stub HTTP server on a loopback port here.
#![cfg(unix)]

use std::io::{Read as _, Write as _};
use std::net::{Shutdown, TcpListener, TcpStream};
// Unix only, as this whole file is (`#![cfg(unix)]` above).
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use pi_rpc::remote::phone_serve::gateway_ports;
use pi_rpc::remote::relay;
use pi_rpc::remote::{Connection, Stream, plain};
use serde_json::{Value, json};

mod project;
use project::ProjectServer;

const SERVER: &str = env!("CARGO_BIN_EXE_gentle-shell-server");

/// A temporary home for the server's state and a stand-in agent; the
/// server is stopped and the folder removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        // Short: the socket path must fit in sun_path.
        let dir = std::env::temp_dir().join(format!("gsg-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let agent = dir.join("gentle-shell");
        std::fs::write(&agent, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755)).unwrap();
        Self(dir)
    }

    fn command(&self, arg: &str) -> Command {
        let mut command = Command::new(SERVER);
        command
            .arg(arg)
            .env("GENTLE_SHELL_SERVER_DIR", self.0.join("state"))
            .env("GENTLE_SHELL_BIN", self.0.join("gentle-shell"));
        for key in relay::LAUNCH_ENV {
            command.env_remove(key);
        }
        command
    }

    /// A client through `stdio`, past `hello`.
    fn client(&self) -> Connection {
        let child = self
            .command("stdio")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let connection = Connection::plain(Stream::Child(child), "test".into()).unwrap();
        connection.send(&plain::hello()).unwrap();
        let hello = plain::first_message(&connection, Duration::from_secs(20)).expect("hello");
        plain::check_hello(&hello).unwrap();
        connection
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = self.command("stop").output();
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A loopback port nothing listens on, nor on the next three, which a
/// gateway there takes too: from 10000-12499, below every
/// system's ephemeral range (Linux 32768-60999, macOS 49152-65535), where
/// port 0 and outgoing connections take theirs, so none of those lands on
/// it meanwhile. The other test files pick theirs apart: server.rs
/// 20000-29999. Still only free when looked at: what binds it itself
/// takes [`bind_free`].
fn free_port() -> u16 {
    static CALLS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let call = CALLS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let start = ((std::process::id() + call * 101) % 625) as u16;
    (0..625)
        .map(|step| 10_000 + (start + step * 7) % 625 * 4)
        .find(|port| (0..4).all(|at| TcpStream::connect(("127.0.0.1", port + at)).is_err()))
        .expect("a free port")
}

/// A loopback listener on a [`free_port`], another one when something took
/// that port first.
fn bind_free() -> (TcpListener, u16) {
    for _ in 0..100 {
        let port = free_port();
        if let Ok(listener) = TcpListener::bind(("127.0.0.1", port)) {
            return (listener, port);
        }
    }
    panic!("no free port could be bound");
}

/// Wait up to `within` for `done`.
fn wait_for(what: &str, within: Duration, done: impl Fn() -> bool) {
    let until = Instant::now() + within;
    while !done() {
        assert!(Instant::now() < until, "{what} never happened");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// How phone access stands, from the next `hosting`.
fn web_of(connection: &Connection) -> relay::WebStatus {
    loop {
        let message =
            plain::first_message(connection, Duration::from_secs(10)).expect("a hosting came");
        if message["type"] == "hosting" {
            return relay::WebStatus::parse(&message).expect("hosting says web");
        }
    }
}

/// How phone access stands in the first `hosting` within `within` that
/// `done` takes, nothing asked meanwhile.
fn web_once(
    connection: &Connection,
    within: Duration,
    done: impl Fn(&relay::WebStatus) -> bool,
) -> relay::WebStatus {
    let until = Instant::now() + within;
    loop {
        let left = until.saturating_duration_since(Instant::now());
        let message = plain::first_message(connection, left).expect("the hosting came in time");
        if message["type"] == "hosting" {
            let web = relay::WebStatus::parse(&message).expect("hosting says web");
            if done(&web) {
                return web;
            }
        }
    }
}

/// Where `tailscale serve` publishes the gateway, as [`stand_in_tailscale`]
/// says.
const PUBLISHED: &str = "https://box.tail1234.ts.net:8444";

/// A stand-in `tailscale` CLI whose `status` says this machine is
/// box.tail1234.ts.net, owned by me@example.com, and whose `serve status`
/// that it publishes `gateway` at [`PUBLISHED`].
fn stand_in_tailscale(scratch: &Scratch, gateway: u16) -> PathBuf {
    let status = json!({
        "BackendState": "Running",
        "Self": {"UserID": 7, "Tags": null, "TailscaleIPs": ["127.0.0.1"],
            "DNSName": "box.tail1234.ts.net."},
        "User": {"7": {"ID": 7, "LoginName": "me@example.com"}}
    });
    std::fs::write(scratch.0.join("status.json"), status.to_string()).unwrap();
    let served = json!({
        "TCP": {"8444": {"HTTPS": true}},
        "Web": {"box.tail1234.ts.net:8444":
            {"Handlers": {"/": {"Proxy": format!("http://127.0.0.1:{gateway}")}}}}
    });
    std::fs::write(scratch.0.join("serve.json"), served.to_string()).unwrap();
    let tailscale = scratch.0.join("tailscale");
    std::fs::write(
        &tailscale,
        format!(
            "#!/bin/sh\ncase \"$1\" in status|serve) cat '{}'/\"$1\".json ;; esac\n",
            scratch.0.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&tailscale, std::fs::Permissions::from_mode(0o755)).unwrap();
    tailscale
}

/// Start a server with phone access on `phone` and its gateway on
/// `gateway`, made host, which [`stand_in_tailscale`] publishes; `extra`
/// options and environment besides.
fn serve(
    scratch: &Scratch,
    phone: u16,
    gateway: u16,
    extra: &[&str],
    env: &[(&str, PathBuf)],
) -> Connection {
    let started = scratch
        .command("start")
        .arg(format!("--web={phone}"))
        .arg(format!("--web-gateway={gateway}"))
        .args(extra)
        .env(
            "GENTLE_SHELL_TAILSCALE",
            stand_in_tailscale(scratch, gateway),
        )
        .envs(env.iter().map(|(key, value)| (*key, value)))
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let client = scratch.client();
    client.send(&relay::make_host(&[])).unwrap();
    let web = web_of(&client);
    assert_eq!(web.error, None);
    assert_eq!(web.prefix.len(), 64);
    client
}

/// What the server answers a client on this machine that asks for a link to
/// `path` on `port`: its address, or why there is none.
fn ask_link(client: &Connection, port: u16, path: &str) -> Result<String, String> {
    let id = format!("{port}{path}");
    client
        .send(&json!({"type": "page_link", "id": id, "port": port, "path": path}))
        .unwrap();
    loop {
        let message = plain::first_message(client, Duration::from_secs(20)).expect("an answer");
        if message["id"] != id.as_str() {
            continue;
        }
        return match message["type"].as_str() {
            Some("page_link") => Ok(message["url"].as_str().unwrap().to_string()),
            _ => Err(message["message"].as_str().unwrap().to_string()),
        };
    }
}

/// The target a link to `path` on `port` opens at, `/__gentle/open?code=…`:
/// a code and nothing else, in the gateway's public address.
fn link_on(client: &Connection, port: u16, path: &str) -> String {
    let url = ask_link(client, port, path).expect("a link");
    let target = url.strip_prefix(PUBLISHED).expect(&url).to_string();
    let code = target.strip_prefix("/__gentle/open?code=").expect(&target);
    assert!(
        code.len() == 64 && code.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "{target}"
    );
    target
}

/// [`link_on`] the root of what `port` serves.
fn link_to(client: &Connection, port: u16) -> String {
    link_on(client, port, "/")
}

/// Open the page on `port` at `gateway`'s address, as its owner.
fn open_page(client: &Connection, gateway: u16, port: u16) {
    let target = link_to(client, port);
    let answer = raw(
        gateway,
        &format!(
            "GET {target} HTTP/1.1\r\nHost: 127.0.0.1:{gateway}\r\n\
             Tailscale-User-Login: me@example.com\r\n\r\n"
        ),
    );
    assert_eq!(goes_to(&answer), "/");
}

/// Where the server keeps the gateway's key.
fn key_file(scratch: &Scratch) -> PathBuf {
    scratch.0.join("state/gateway-key")
}

/// The gateway's key: 64 hex digits, from `<state>/gateway-key`.
fn key_of(scratch: &Scratch) -> String {
    let key = std::fs::read_to_string(key_file(scratch)).expect("the gateway's key is saved");
    let key = key.trim().to_string();
    assert!(
        key.len() == 64 && key.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "{key}"
    );
    key
}

/// The `__gentle_target_<listener>` value that names `port` on `machine`,
/// signed as the gateway signs it with its `key`: `<machine>:<port>:<signature>`,
/// the signature HMAC-SHA256 of `<listener>:<machine>:<port>` keyed by the
/// key's text, in lowercase hex.
fn signed_target(key: &str, listener: u16, machine: &str, port: u16) -> String {
    use ring::hmac;
    let named = format!("{machine}:{port}");
    let signature = hmac::sign(
        &hmac::Key::new(hmac::HMAC_SHA256, key.as_bytes()),
        format!("{listener}:{named}").as_bytes(),
    );
    let hex: String = signature
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("{named}:{hex}")
}

/// `request` as sent to loopback `port`: the answer, as much of it as came
/// within five seconds (empty when the connection was closed first).
fn raw(port: u16, request: &str) -> Vec<u8> {
    let mut socket = TcpStream::connect(("127.0.0.1", port)).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let _ = socket.write_all(request.as_bytes());
    let mut answer = Vec::new();
    let _ = socket.read_to_end(&mut answer);
    answer
}

fn text(answer: &[u8]) -> String {
    String::from_utf8_lossy(answer).into_owned()
}

/// What the stub dev server answers a plain request with, close-delimited.
const UPSTREAM_ANSWER: &[u8] =
    b"HTTP/1.1 207 Multi-Status\r\nContent-Type: text/plain\r\nX-Up: yes\r\n\r\nbody from upstream\x00\xff";

/// [`UPSTREAM_ANSWER`] as the gateway passes it on: never stored, and its
/// connection closes.
const CLOSED_ANSWER: &[u8] =
    b"HTTP/1.1 207 Multi-Status\r\nContent-Type: text/plain\r\nX-Up: yes\r\n\
    Cache-Control: no-store\r\nConnection: close\r\n\r\nbody from upstream\x00\xff";

/// What it answers `/keepalive`, keeping the connection open after.
const KEEP_ALIVE_HEAD: &str = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: keep-alive\r\n\
    Keep-Alive: timeout=5\r\n\r\n";

/// What it answers `/chunked`, keeping the connection open after.
const CHUNKED_ANSWER: &str = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n\
    3;x=y\r\nabc\r\n0\r\nX-Trailer: t\r\n\r\n";

/// What it answers `/chunked-length`, keeping the connection open after:
/// chunked, and with a `Content-Length` too (that of what the chunks carry,
/// which a client taking it would read the chunks' framing by).
const CHUNKED_WITH_LENGTH: &str = "HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\
    Transfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\n\r\n";

/// The page the stub dev server serves at `/doc` and its kin.
const PAGE: &str = "<!doctype html><html lang=\"en\"><HEAD data-x=\"1\">\n\
    <title>Page</title></head><body><header>hi</header></body></html>";

/// What the stub dev server answers the page paths with, kept open: `/doc`
/// ([`PAGE`] by length), `/doc-chunked` (in two chunks, with a trailer),
/// `/doc-gzip` (compressed) and `/doc-missing` (404); none for another.
fn page_answer(method: &str, path: &str) -> Option<Vec<u8>> {
    let by_length = |status: &str, kind: &str, more: &str, body: &[u8]| {
        let mut answer = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\
             Connection: keep-alive\r\n{more}\r\n",
            body.len()
        )
        .into_bytes();
        if method != "HEAD" {
            answer.extend_from_slice(body);
        }
        answer
    };
    let html = "text/html; charset=utf-8";
    Some(match path {
        "/doc" => by_length("200 OK", html, "ETag: \"p1\"\r\n", PAGE.as_bytes()),
        "/doc-chunked" => {
            let (one, two) = PAGE.split_at(20);
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: Text/HTML\r\nTransfer-Encoding: chunked\r\n\r\n\
                 {:x}\r\n{one}\r\n{:x};x=y\r\n{two}\r\n0\r\nX-Trailer: t\r\n\r\n",
                one.len(),
                two.len()
            )
            .into_bytes()
        }
        "/doc-gzip" => by_length(
            "200 OK",
            html,
            "Content-Encoding: gzip\r\n",
            b"\x1f\x8b\x08gz",
        ),
        "/doc-missing" => by_length("404 Not Found", html, "", PAGE.as_bytes()),
        _ => return None,
    })
}

/// A stub dev server on a loopback port that keeps reading requests on a
/// connection: each one's head and body is sent on its channel. A WebSocket
/// upgrade gets 101, `hello` and an echo of what follows; one to
/// `/no-upgrade` gets 404 instead, and the connection stays open, as it does
/// after `/keepalive` ([`KEEP_ALIVE_HEAD`] and `ok`), `/chunked`
/// ([`CHUNKED_ANSWER`]), `/chunked-length` ([`CHUNKED_WITH_LENGTH`]), `/http10` (an HTTP/1.0 answer by length) and the
/// pages of [`page_answer`]; anything else gets [`UPSTREAM_ANSWER`], closed.
struct Upstream {
    port: u16,
    heads: mpsc::Receiver<String>,
}

/// The next request on `socket` (`buffer` holds what came after the last):
/// its head and its body (by Content-Length, or chunked); none once closed.
fn read_request(socket: &mut TcpStream, buffer: &mut Vec<u8>) -> Option<(String, String)> {
    let mut chunk = [0u8; 4096];
    let mut more = |buffer: &mut Vec<u8>| match socket.read(&mut chunk) {
        Ok(0) | Err(_) => None,
        Ok(read) => {
            buffer.extend_from_slice(&chunk[..read]);
            Some(())
        }
    };
    let head_end = loop {
        if let Some(at) = buffer.windows(4).position(|w| w == b"\r\n\r\n") {
            break at + 4;
        }
        more(buffer)?;
    };
    let head = String::from_utf8_lossy(&buffer[..head_end]).into_owned();
    let body_end = if head.contains("\r\nTransfer-Encoding: chunked\r\n") {
        loop {
            if let Some(at) = buffer[head_end..]
                .windows(5)
                .position(|w| w == b"0\r\n\r\n")
            {
                break head_end + at + 5;
            }
            more(buffer)?;
        }
    } else {
        let length = head
            .lines()
            .find_map(|line| line.strip_prefix("Content-Length: "))
            .map_or(0, |length| length.trim().parse::<usize>().unwrap());
        while buffer.len() < head_end + length {
            more(buffer)?;
        }
        head_end + length
    };
    let body = String::from_utf8_lossy(&buffer[head_end..body_end]).into_owned();
    buffer.drain(..body_end);
    Some((head, body))
}

impl Upstream {
    fn start() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let (sent, heads) = mpsc::channel();
        std::thread::spawn(move || {
            for socket in listener.incoming() {
                let Ok(mut socket) = socket else { return };
                let sent = sent.clone();
                std::thread::spawn(move || {
                    let mut buffer = Vec::new();
                    while let Some((head, body)) = read_request(&mut socket, &mut buffer) {
                        let _ = sent.send(format!("{head}{body}"));
                        let mut words = head.split(' ');
                        let (method, path) = (words.next().unwrap(), words.next().unwrap());
                        if head.contains("\r\nUpgrade: websocket\r\n") && path != "/no-upgrade" {
                            let _ = socket.write_all(
                                b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\
                                  Connection: Upgrade\r\n\r\nhello",
                            );
                            let mut chunk = [0u8; 4096];
                            loop {
                                match socket.read(&mut chunk) {
                                    Ok(0) | Err(_) => return,
                                    Ok(read) => {
                                        if socket.write_all(&chunk[..read]).is_err() {
                                            return;
                                        }
                                    }
                                }
                            }
                        }
                        let answer = match path {
                            "/no-upgrade" => {
                                "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".into()
                            }
                            "/keepalive" if method == "HEAD" => KEEP_ALIVE_HEAD.into(),
                            "/keepalive" => format!("{KEEP_ALIVE_HEAD}ok").into_bytes(),
                            "/chunked" => CHUNKED_ANSWER.into(),
                            "/chunked-length" => CHUNKED_WITH_LENGTH.into(),
                            "/http10" => b"HTTP/1.0 200 OK\r\nContent-Length: 2\r\n\r\nok".to_vec(),
                            _ => match page_answer(method, path.split('?').next().unwrap()) {
                                Some(answer) => answer,
                                None => {
                                    let _ = socket.write_all(UPSTREAM_ANSWER);
                                    return;
                                }
                            },
                        };
                        if socket.write_all(&answer).is_err() {
                            return;
                        }
                    }
                });
            }
        });
        Self { port, heads }
    }

    /// The next request that reached it.
    fn next(&self) -> String {
        self.heads
            .recv_timeout(Duration::from_secs(10))
            .expect("the request reached the dev server")
    }

    /// That no request reached it.
    fn untouched(&self) {
        assert_eq!(
            self.heads.recv_timeout(Duration::from_millis(500)).ok(),
            None
        );
    }
}

/// `request` as sent to loopback `port`: the whole answer, which must end
/// with the connection closed, not merely go quiet.
fn closed(port: u16, request: &[u8]) -> Vec<u8> {
    let mut socket = TcpStream::connect(("127.0.0.1", port)).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    socket.write_all(request).unwrap();
    let mut answer = Vec::new();
    match socket.read_to_end(&mut answer) {
        Ok(_) => answer,
        Err(error) => panic!("not closed ({error}) after {}", text(&answer)),
    }
}

/// The status of an HTTP answer.
fn status(answer: &[u8]) -> u16 {
    text(answer)
        .split(' ')
        .nth(1)
        .and_then(|status| status.parse().ok())
        .unwrap_or_else(|| panic!("not an HTTP answer: {}", text(answer)))
}

/// An HTTP answer's body.
fn body(answer: &[u8]) -> String {
    let answer = text(answer);
    answer.split_once("\r\n\r\n").unwrap().1.to_string()
}

/// The gateway's own answer `status`, `{"error": why}`, closing its
/// connection.
fn refusal(status: u16, why: &str) -> String {
    let reason = match status {
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        408 => "Request Timeout",
        502 => "Bad Gateway",
        504 => "Gateway Timeout",
        _ => panic!("no reason for {status}"),
    };
    let body = json!({ "error": why }).to_string();
    format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nX-Frame-Options: DENY\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

/// Where `answer`, which opens a page, takes the browser: a redirect, or, with
/// something to clear there first, a page of the gateway's own that goes on.
fn goes_to(answer: &[u8]) -> String {
    let said = text(answer);
    let (head, body) = said.split_once("\r\n\r\n").unwrap();
    if status(answer) == 303 {
        assert!(!said.contains("Clear-Site-Data"), "{said}");
        assert_eq!(body, "", "{said}");
        let to = head.split_once("\r\nLocation: ").expect(&said).1;
        return to.split("\r\n").next().unwrap().to_string();
    }
    assert_eq!(status(answer), 200, "{said}");
    for header in [
        "Clear-Site-Data: \"storage\"",
        "Content-Type: text/html; charset=utf-8",
        "Referrer-Policy: no-referrer",
        "Cache-Control: no-store",
        &format!("Content-Length: {}", body.len()),
    ] {
        assert!(head.contains(&format!("\r\n{header}")), "{header}: {said}");
    }
    body.strip_prefix("<!doctype html><meta http-equiv=\"refresh\" content=\"0;url=")
        .and_then(|rest| rest.strip_suffix("\">"))
        .expect(&said)
        .to_string()
}

/// Why `/__gentle/open` turned a link away, in `answer`: always a redirect to
/// the page that says so for `code`, off the address that carries a code,
/// which nothing in it repeats, with nothing set nor stored.
fn turned_away(answer: &[u8], code: &str) -> String {
    let said = text(answer);
    let (head, body) = said.split_once("\r\n\r\n").unwrap();
    assert_eq!(
        head,
        format!(
            "HTTP/1.1 303 See Other\r\nLocation: /__gentle/refused/{code}\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\n\
             Referrer-Policy: no-referrer\r\nCache-Control: no-store\r\n\
             Connection: close",
            body.len()
        ),
        "{said}"
    );
    let body: Value = serde_json::from_str(body).unwrap();
    body["error"].as_str().unwrap().to_string()
}

/// The gateway's 409: no preview chosen, closing its connection.
fn no_preview() -> String {
    let body = "No page is chosen here: open its link again.";
    format!(
        "HTTP/1.1 409 Conflict\r\nContent-Type: text/plain; charset=utf-8\r\n\
         Content-Length: {}\r\nCache-Control: no-store\r\nX-Frame-Options: DENY\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

/// A connection to loopback `port`, its reads given up after 20 s.
fn connect(port: u16) -> TcpStream {
    let socket = TcpStream::connect(("127.0.0.1", port)).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    socket
}

/// The next `length` bytes from `socket`, failing when it closes first.
fn read_exactly(socket: &mut TcpStream, length: usize) -> String {
    let mut got = vec![0u8; length];
    if let Err(error) = socket.read_exact(&mut got) {
        panic!("{length} bytes never came ({error})");
    }
    text(&got)
}

/// That `socket` is still open with nothing more to read.
fn open_and_quiet(socket: &mut TcpStream) {
    socket
        .set_read_timeout(Some(Duration::from_millis(300)))
        .unwrap();
    match socket.read(&mut [0u8; 64]) {
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            ) => {}
        other => panic!("the connection was not kept quiet and open: {other:?}"),
    }
    socket
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
}

/// Through `tailscale serve` only this machine's owner gets in; the owner
/// opens a preview (cookie, 303), its requests reach the dev server
/// rewritten as if made there, and the answer comes back byte for byte; a
/// WebSocket upgrade is spliced both ways; ports that aren't previews and
/// another machine are refused.
#[test]
fn the_gateway_lets_the_owner_preview_a_local_port_through_tailscale_serve() {
    let scratch = Scratch::new("gwowner");
    let upstream = Upstream::start();
    let (phone, gateway) = (free_port(), free_port());
    let client = serve(&scratch, phone, gateway, &[], &[]);
    let up = upstream.port;
    let key = key_of(&scratch);
    let owner = "Tailscale-User-Login: me@example.com\r\n";
    let host = format!("Host: 127.0.0.1:{gateway}\r\n");
    let get = |target: &str, headers: &str| {
        raw(
            gateway,
            &format!("GET {target} HTTP/1.1\r\n{host}{headers}\r\n"),
        )
    };

    // Nobody without tailscale serve's header, nor anyone but the owner.
    let chosen = signed_target(&key, gateway, "this", up);
    let cookie = format!("Cookie: __gentle_key={key}; __gentle_target_{gateway}={chosen}\r\n");
    let answer = get("/", &cookie);
    assert_eq!(status(&answer), 403, "{}", text(&answer));
    assert_eq!(
        serde_json::from_str::<Value>(&body(&answer)).unwrap(),
        json!({"error": "phone access answers through tailscale serve, to this machine's owner"})
    );
    let answer = get(
        "/",
        &format!("{cookie}Tailscale-User-Login: you@example.com\r\n"),
    );
    assert_eq!(status(&answer), 403, "{}", text(&answer));
    let answer = get("/__gentle/health", "");
    assert_eq!(status(&answer), 403, "{}", text(&answer));
    upstream.untouched();
    // Named as another machine, even the owner isn't let in.
    let answer = raw(
        gateway,
        &format!("GET / HTTP/1.1\r\nHost: evil.example\r\n{owner}{cookie}\r\n"),
    );
    assert_eq!(status(&answer), 403, "{}", text(&answer));
    upstream.untouched();

    // The owner: healthy, and opens a preview of the dev server.
    let answer = get("/__gentle/health", owner);
    assert_eq!(status(&answer), 200, "{}", text(&answer));
    assert_eq!(body(&answer), r#"{"ok":true}"#);
    let answer = get(&link_to(&client, up), owner);
    let said = text(&answer);
    assert_eq!(goes_to(&answer), "/");
    assert!(
        said.contains(&format!(
            "\r\nSet-Cookie: __gentle_target_{gateway}={chosen}; Path=/; HttpOnly; SameSite=Lax\r\n"
        )),
        "{said}"
    );
    assert!(
        said.contains(&format!(
            "\r\nSet-Cookie: __gentle_key={key}; Path=/; HttpOnly; SameSite=Lax\r\n"
        )),
        "{said}"
    );
    let answer = get(&link_on(&client, up, "/app/?x=1"), owner);
    assert_eq!(goes_to(&answer), "/app/?x=1");
    // Never somewhere else.
    for bad in ["//evil.example", "/\\evil.example", "evil", "", "/a\r\nX:1"] {
        assert_eq!(
            ask_link(&client, up, bad),
            Err("a link's path must be one on the page's server: it starts with one /".into()),
            "{bad}"
        );
    }
    let answer = get("/__gentle/other", owner);
    assert_eq!(status(&answer), 404, "{}", text(&answer));
    upstream.untouched();

    // A request from its own page through tailscale serve goes to the dev
    // server as if made on this machine, and its answer comes back as it was
    // but for its connection, which closes.
    let answer = closed(
        gateway,
        format!(
            "GET /src/main.ts?v=1%202 HTTP/1.1\r\nHost: box.tail1234.ts.net:8443\r\n\
             {owner}Tailscale-User-Name: Me\r\nX-Forwarded-Proto: https\r\n\
             X-Forwarded-Host: box.tail1234.ts.net:8443\r\nX-Forwarded-For: 100.101.1.2\r\n\
             Origin: https://box.tail1234.ts.net:8443\r\n\
             Cookie: a=1; __gentle_target_{gateway}={chosen}; __gentle_key={key}; b=2\r\n\
             X-Custom: kept\r\nConnection: keep-alive\r\n\r\n"
        )
        .as_bytes(),
    );
    assert_eq!(answer, CLOSED_ANSWER, "{}", text(&answer));
    assert_eq!(
        upstream.next(),
        format!(
            "GET /src/main.ts?v=1%202 HTTP/1.1\r\nHost: localhost:{up}\r\n\
             Origin: http://localhost:{up}\r\n\
             Cookie: a=1; b=2\r\nX-Custom: kept\r\nConnection: close\r\n\r\n"
        )
    );
    // Its only cookies gone, no Cookie at all; a body goes along.
    let answer = raw(
        gateway,
        &format!(
            "POST /api HTTP/1.1\r\n{host}{owner}{cookie}\
             Content-Length: 5\r\n\r\nhello"
        ),
    );
    assert_eq!(answer, CLOSED_ANSWER, "{}", text(&answer));
    assert_eq!(
        upstream.next(),
        format!(
            "POST /api HTTP/1.1\r\nHost: localhost:{up}\r\nContent-Length: 5\r\n\
             Connection: close\r\n\r\nhello"
        )
    );

    // A connection kept open lets in each request on it anew: one behind
    // the owner's from someone else, or without tailscale serve's header,
    // is refused, nothing of it forwarded, and the connection closed.
    for (login, why) in [
        (
            "Tailscale-User-Login: you@example.com\r\n",
            "you@example.com is not this machine's owner in Tailscale",
        ),
        (
            "",
            "phone access answers through tailscale serve, to this machine's owner",
        ),
    ] {
        let first = format!("GET /keepalive HTTP/1.1\r\n{host}{owner}{cookie}\r\n");
        let second = format!("GET /x HTTP/1.1\r\n{host}{login}{cookie}\r\n");
        let answer = closed(gateway, format!("{first}{second}").as_bytes());
        assert_eq!(
            text(&answer),
            format!(
                "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nCache-Control: no-store\r\n\r\nok{}",
                refusal(403, why)
            )
        );
        assert!(upstream.next().starts_with("GET /keepalive HTTP/1.1\r\n"));
    }
    upstream.untouched();

    // A WebSocket (HMR): upgraded, then bytes both ways.
    let mut socket = TcpStream::connect(("127.0.0.1", gateway)).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    write!(
        socket,
        "GET /hmr HTTP/1.1\r\n{host}{owner}{cookie}\
         Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: abc\r\n\r\n"
    )
    .unwrap();
    let read_until = |socket: &mut TcpStream, end: &str| {
        let mut got = Vec::new();
        let mut chunk = [0u8; 1024];
        while !text(&got).ends_with(end) {
            let read = socket.read(&mut chunk).unwrap();
            assert!(read > 0, "closed after {}", text(&got));
            got.extend_from_slice(&chunk[..read]);
        }
        text(&got)
    };
    let upgraded = read_until(&mut socket, "hello");
    assert!(
        upgraded.starts_with("HTTP/1.1 101 Switching Protocols\r\n"),
        "{upgraded}"
    );
    assert_eq!(
        upstream.next(),
        format!(
            "GET /hmr HTTP/1.1\r\nHost: localhost:{up}\r\nUpgrade: websocket\r\n\
             Connection: Upgrade\r\nSec-WebSocket-Key: abc\r\n\r\n"
        )
    );
    for message in ["one", "two"] {
        socket.write_all(message.as_bytes()).unwrap();
        assert_eq!(read_until(&mut socket, message), message);
    }
    drop(socket);

    // Not a preview: no port, phone access, the gateway itself.
    for (port, why) in [
        (0, "no page is on it"),
        (phone, "it is phone access's"),
        (gateway, "it is one of those links open through"),
    ] {
        assert_eq!(
            ask_link(&client, port, "/"),
            Err(format!("port {port} can't be opened as a page: {why}"))
        );
        let answer = get(
            "/",
            &format!(
                "{owner}Cookie: __gentle_key={key}; __gentle_target_{gateway}={}\r\n",
                signed_target(&key, gateway, "this", port)
            ),
        );
        assert_eq!(status(&answer), 403, "{port}: {}", text(&answer));
    }
    // Another machine.
    let answer = get(
        "/",
        &format!(
            "{owner}Cookie: __gentle_key={key}; __gentle_target_{gateway}={}\r\n",
            signed_target(&key, gateway, "box", up)
        ),
    );
    assert_eq!(status(&answer), 404, "{}", text(&answer));
    upstream.untouched();
}

/// With `--web-local` the gateway serves this machine's requests without
/// tailscale serve; with no preview chosen it says so; it runs exactly while
/// phone access serves, and stopping cuts what it spliced.
#[test]
fn the_gateway_serves_only_while_phone_access_does() {
    let scratch = Scratch::new("gwlocal");
    let upstream = Upstream::start();
    let (phone, gateway) = (free_port(), free_port());
    let started = scratch
        .command("start")
        .arg(format!("--web={phone}"))
        .arg(format!("--web-gateway={gateway}"))
        .arg("--web-local")
        .env(
            "GENTLE_SHELL_TAILSCALE",
            stand_in_tailscale(&scratch, gateway),
        )
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    // Not the host yet: neither listens.
    let client = scratch.client();
    client.send(&relay::web(None)).unwrap();
    assert!(web_of(&client).error.is_some());
    assert!(TcpStream::connect(("127.0.0.1", gateway)).is_err());

    client.send(&relay::make_host(&[])).unwrap();
    assert_eq!(web_of(&client).error, None);
    let up = upstream.port;
    let key = key_of(&scratch);
    let host = format!("Host: localhost:{gateway}\r\n");
    let chosen = signed_target(&key, gateway, "this", up);
    // No preview chosen, or none the gateway signed.
    for cookie in [
        format!("Cookie: __gentle_key={key}\r\n"),
        format!("Cookie: a=1; __gentle_key={key}\r\n"),
        format!("Cookie: __gentle_key={key}; __gentle_target_{gateway}=this\r\n"),
        format!("Cookie: __gentle_key={key}; __gentle_target_{gateway}=this:{up}\r\n"),
    ] {
        let answer = raw(gateway, &format!("GET / HTTP/1.1\r\n{host}{cookie}\r\n"));
        assert_eq!(status(&answer), 409, "{cookie}: {}", text(&answer));
        assert!(
            body(&answer).contains("No page is chosen here"),
            "{}",
            text(&answer)
        );
    }
    upstream.untouched();
    open_page(&client, gateway, up);
    let answer = raw(
        gateway,
        &format!(
            "GET /page HTTP/1.1\r\n{host}Cookie: __gentle_key={key}; __gentle_target_{gateway}={chosen}\r\n\r\n"
        ),
    );
    assert_eq!(answer, CLOSED_ANSWER, "{}", text(&answer));
    upstream.next();
    // The port is kept for the next start.
    let saved: Value =
        serde_json::from_str(&std::fs::read_to_string(scratch.0.join("state/web.json")).unwrap())
            .unwrap();
    assert_eq!(saved["gatewayPort"], gateway);

    // A WebSocket open while phone access is switched off is cut.
    let mut socket = TcpStream::connect(("127.0.0.1", gateway)).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    write!(
        socket,
        "GET /hmr HTTP/1.1\r\n{host}Cookie: __gentle_key={key}; __gentle_target_{gateway}={chosen}\r\n\
         Upgrade: websocket\r\nConnection: Upgrade\r\n\r\n"
    )
    .unwrap();
    let mut got = Vec::new();
    let mut chunk = [0u8; 1024];
    while !text(&got).ends_with("hello") {
        let read = socket.read(&mut chunk).unwrap();
        assert!(read > 0);
        got.extend_from_slice(&chunk[..read]);
    }
    upstream.next();
    client.send(&relay::web(Some(false))).unwrap();
    assert!(!web_of(&client).on);
    assert!(TcpStream::connect(("127.0.0.1", gateway)).is_err());
    assert!(TcpStream::connect(("127.0.0.1", phone)).is_err());
    // Closed, not merely quiet until the read timeout.
    match socket.read(&mut chunk) {
        Ok(0) => {}
        Err(error)
            if !matches!(
                error.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            ) => {}
        other => panic!("the spliced connection was not cut: {other:?}"),
    }

    // Switched on again, both serve again.
    client.send(&relay::web(Some(true))).unwrap();
    assert_eq!(web_of(&client).error, None);
    let answer = raw(
        gateway,
        &format!("GET /__gentle/health HTTP/1.1\r\n{host}\r\n"),
    );
    assert_eq!(status(&answer), 200, "{}", text(&answer));
}

/// Start a server with phone access and its gateway for `--web-local`
/// requests, made host: the client, and the gateway's port.
fn serve_local(scratch: &Scratch) -> (Connection, u16) {
    let gateway = free_port();
    let client = serve(scratch, free_port(), gateway, &["--web-local"], &[]);
    (client, gateway)
}

/// What the client sends behind a request is the next request, checked
/// anew as the first was: one that wouldn't be let in alone never reaches
/// the dev server, wherever the request before it ends (its head, a body
/// by length or chunked, a body shorter than what was sent). Behind an
/// upgrade nothing more is read. A request saying `Connection: close` has
/// its answer closed, whether the dev server keeps its own open or not.
#[test]
fn the_gateway_checks_every_request_behind_another_and_never_lets_one_skip() {
    let scratch = Scratch::new("gwone");
    let upstream = Upstream::start();
    let (client, gateway) = serve_local(&scratch);
    let up = upstream.port;
    let key = key_of(&scratch);
    open_page(&client, gateway, up);
    let chosen = signed_target(&key, gateway, "this", up);
    let head = |method: &str, path: &str, more: &str| {
        format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{gateway}\r\n\
             Cookie: __gentle_key={key}; __gentle_target_{gateway}={chosen}\r\n{more}\r\n"
        )
    };
    // Without the gateway's key: never let in alone.
    let smuggled = format!(
        "GET /x HTTP/1.1\r\nHost: 127.0.0.1:{gateway}\r\n\
         Cookie: __gentle_target_{gateway}={chosen}\r\n\r\n"
    );
    let kept = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nCache-Control: no-store\r\n\r\nok";
    let refused = refusal(404, "not found");

    // An upgrade the dev server refuses, its connection kept: the answer,
    // closed, and the request behind it never sent.
    let upgrade = head(
        "GET",
        "/no-upgrade",
        "Upgrade: websocket\r\nConnection: Upgrade\r\n",
    );
    let answer = closed(gateway, format!("{upgrade}{smuggled}").as_bytes());
    assert_eq!(
        text(&answer),
        "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n"
    );
    assert!(upstream.next().starts_with("GET /no-upgrade HTTP/1.1\r\n"));
    upstream.untouched();
    // The same, sent once the answer came.
    let mut socket = TcpStream::connect(("127.0.0.1", gateway)).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    socket.write_all(upgrade.as_bytes()).unwrap();
    let answer = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nCache-Control: no-store\r\n\
                  Connection: close\r\n\r\n";
    assert_eq!(read_exactly(&mut socket, answer.len()), answer);
    let _ = socket.write_all(smuggled.as_bytes());
    let mut rest = Vec::new();
    assert!(socket.read_to_end(&mut rest).is_ok(), "closed");
    assert_eq!(text(&rest), "");
    upstream.next();
    upstream.untouched();

    // A dev server that keeps its connections: the answer by its length,
    // then the request behind it refused.
    let answer = closed(
        gateway,
        format!("{}{smuggled}", head("GET", "/keepalive", "")).as_bytes(),
    );
    assert_eq!(text(&answer), format!("{kept}{refused}"));
    upstream.next();
    upstream.untouched();
    // Saying `Connection: close`: closed, whatever the dev server does.
    let closing = "Connection: close\r\n";
    let closed_keep = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nCache-Control: no-store\r\nConnection: close\r\n\r\nok";
    let answer = closed(
        gateway,
        format!("{}{smuggled}", head("GET", "/keepalive", closing)).as_bytes(),
    );
    assert_eq!(text(&answer), closed_keep);
    upstream.next();
    let answer = closed(gateway, head("HEAD", "/keepalive", closing).as_bytes());
    assert_eq!(
        text(&answer),
        "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n"
    );
    upstream.next();
    let answer = closed(gateway, head("GET", "/chunked", closing).as_bytes());
    assert_eq!(
        text(&answer),
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n\
         3;x=y\r\nabc\r\n0\r\nX-Trailer: t\r\n\r\n"
    );
    upstream.next();
    upstream.untouched();

    // A body goes along by its own framing, and what follows it is the
    // next request, refused.
    let posted = head("POST", "/keepalive", "Transfer-Encoding: chunked\r\n");
    let answer = closed(
        gateway,
        format!("{posted}5\r\nhello\r\n0\r\n\r\n{smuggled}").as_bytes(),
    );
    assert_eq!(text(&answer), format!("{kept}{refused}"));
    assert!(upstream.next().ends_with(
        "Transfer-Encoding: chunked\r\nConnection: close\r\n\r\n5\r\nhello\r\n0\r\n\r\n"
    ));
    upstream.untouched();
    let posted = head("POST", "/keepalive", "Content-Length: 5\r\n");
    let answer = closed(gateway, format!("{posted}hello{smuggled}").as_bytes());
    assert_eq!(text(&answer), format!("{kept}{refused}"));
    assert!(upstream.next().ends_with("Connection: close\r\n\r\nhello"));
    upstream.untouched();
    // A body shorter than what was sent: the rest is read as a request of
    // its own (`loGET /x`), let in or not as any other.
    let posted = head("POST", "/keepalive", "Content-Length: 3\r\n");
    let answer = closed(gateway, format!("{posted}hello{smuggled}").as_bytes());
    assert_eq!(text(&answer), format!("{kept}{refused}"));
    assert!(upstream.next().ends_with("Connection: close\r\n\r\nhel"));
    upstream.untouched();
    // A body whose length can't be told is refused.
    for framing in [
        "Transfer-Encoding: chunked\r\nContent-Length: 5\r\n",
        "Transfer-Encoding: gzip\r\n",
        "Content-Length: 5\r\nContent-Length: 6\r\n",
        "Content-Length: x\r\n",
    ] {
        let answer = closed(
            gateway,
            format!("{}hello", head("POST", "/keepalive", framing)).as_bytes(),
        );
        assert_eq!(status(&answer), 400, "{framing}: {}", text(&answer));
    }
    upstream.untouched();
}

/// What a page of another site sends, a proxy's request, or a header that
/// isn't text, never reaches the dev server.
#[test]
fn the_gateway_refuses_other_sites_proxy_requests_and_binary_headers() {
    let scratch = Scratch::new("gwrefuse");
    let upstream = Upstream::start();
    let (client, gateway) = serve_local(&scratch);
    let up = upstream.port;
    let key = key_of(&scratch);
    open_page(&client, gateway, up);
    let cookie = format!(
        "Cookie: __gentle_key={key}; __gentle_target_{gateway}={}\r\n",
        signed_target(&key, gateway, "this", up)
    );
    let host = format!("Host: 127.0.0.1:{gateway}\r\n");

    // Another site's page, by any method, a WebSocket too.
    let other = "Origin: https://other.tail1234.ts.net\r\n";
    for request in [
        format!("GET / HTTP/1.1\r\n{host}{cookie}{other}\r\n"),
        format!("POST / HTTP/1.1\r\n{host}{cookie}{other}Content-Length: 0\r\n\r\n"),
        format!(
            "GET /hmr HTTP/1.1\r\n{host}{cookie}{other}Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\r\n"
        ),
        // Its own host, but another scheme than it was reached by.
        format!("GET / HTTP/1.1\r\n{host}{cookie}Origin: https://127.0.0.1:{gateway}\r\n\r\n"),
        format!("GET / HTTP/1.1\r\n{host}{cookie}Origin: null\r\n\r\n"),
    ] {
        let answer = closed(gateway, request.as_bytes());
        assert_eq!(status(&answer), 403, "{request}: {}", text(&answer));
    }
    upstream.untouched();
    // `Origin: null` with nothing that says whose it is, or another's: a page
    // of another site's form, a sandboxed frame's, one that says nothing.
    let whole = "Sec-Fetch-Mode: navigate\r\nSec-Fetch-Dest: document\r\n";
    let framed = "Sec-Fetch-Mode: navigate\r\nSec-Fetch-Dest: iframe\r\n";
    for site in ["cross-site", "same-site", "none", "same-origin, cross-site"] {
        for how in ["", whole, framed] {
            let request = format!(
                "POST /form HTTP/1.1\r\n{host}{cookie}Origin: null\r\n\
                 Sec-Fetch-Site: {site}\r\n{how}Content-Length: 2\r\n\r\nhi"
            );
            let answer = closed(gateway, request.as_bytes());
            assert_eq!(status(&answer), 403, "{request}: {}", text(&answer));
        }
    }
    upstream.untouched();
    // Its own page's form, with `Referrer-Policy: no-referrer`: the browser
    // hides its origin, and says it is the same.
    let form = format!(
        "POST /form HTTP/1.1\r\n{host}{cookie}Origin: null\r\n\
         Sec-Fetch-Site: same-origin\r\n{whole}Content-Length: 2\r\n\r\nhi"
    );
    assert_eq!(closed(gateway, form.as_bytes()), CLOSED_ANSWER);
    let sent = upstream.next();
    assert!(
        sent.contains(&format!("\r\nOrigin: http://localhost:{up}\r\n")) && sent.ends_with("hi"),
        "{sent}"
    );
    // Its own page, over http here or https behind tailscale serve.
    for (more, origin) in [
        (String::new(), format!("http://127.0.0.1:{gateway}")),
        (
            "X-Forwarded-Proto: https\r\n".to_string(),
            format!("https://127.0.0.1:{gateway}"),
        ),
    ] {
        let answer = closed(
            gateway,
            format!("GET / HTTP/1.1\r\n{host}{cookie}{more}Origin: {origin}\r\n\r\n").as_bytes(),
        );
        assert_eq!(answer, CLOSED_ANSWER, "{}", text(&answer));
        assert!(
            upstream
                .next()
                .contains(&format!("\r\nOrigin: http://localhost:{up}\r\n"))
        );
    }

    // A proxy's request: another host's URL, a tunnel, the whole server.
    for line in [
        format!("GET http://127.0.0.1:{up}/ HTTP/1.1"),
        format!("CONNECT 127.0.0.1:{up} HTTP/1.1"),
        "OPTIONS * HTTP/1.1".to_string(),
    ] {
        let answer = closed(gateway, format!("{line}\r\n{host}{cookie}\r\n").as_bytes());
        assert_eq!(status(&answer), 400, "{line}: {}", text(&answer));
    }
    upstream.untouched();

    // A header that isn't UTF-8 is refused, not passed on altered.
    let mut request = format!("GET / HTTP/1.1\r\n{host}{cookie}X-Bin: a").into_bytes();
    request.extend_from_slice(b"\xff\xfe\r\n\r\n");
    let answer = closed(gateway, &request);
    assert_eq!(status(&answer), 400, "{}", text(&answer));
    upstream.untouched();
}

/// At most 128 connections at once: one more that waited its turn for
/// nothing (300 ms here) is told so, 503 with
/// `Retry-After: 1`, and closed, and the server's log says so once per
/// burst, not once per connection: one connection taken while still at the
/// cap (one left, another came) is the same burst; only back to at most 112
/// open is the next one another. Once they leave, it serves again.
#[test]
fn the_gateway_caps_its_connections() {
    let scratch = Scratch::new("gwcap");
    let gateway = free_port();
    let wait = [("GENTLE_SHELL_SERVER_TEST_GATEWAY_WAIT_MS", "300".into())];
    let _client = serve(&scratch, free_port(), gateway, &["--web-local"], &wait);
    let get = format!("GET /__gentle/health HTTP/1.1\r\nHost: 127.0.0.1:{gateway}\r\n\r\n");
    let open = format!(
        "GET /__gentle/open?code=c HTTP/1.1\r\n\
         Host: 127.0.0.1:{gateway}\r\n\r\n"
    );
    let why = r#"{"error":"the preview gateway is busy: too many connections at once"}"#;
    let busy = format!(
        "HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nRetry-After: 1\r\nCache-Control: no-store\r\n\
         Connection: close\r\n\r\n{why}",
        why.len()
    );
    let said = || {
        std::fs::read_to_string(scratch.0.join("state/server.log"))
            .unwrap_or_default()
            .matches("preview gateway: busy")
            .count()
    };
    for burst in 1..=2 {
        let held: Vec<TcpStream> = (0..128)
            .map(|_| TcpStream::connect(("127.0.0.1", gateway)).unwrap())
            .collect();
        std::thread::sleep(Duration::from_millis(500));
        for _ in 0..3 {
            let asked = Instant::now();
            let answer = closed(gateway, get.as_bytes());
            assert_eq!(text(&answer), busy);
            assert!(asked.elapsed() >= Duration::from_millis(300));
        }
        // Nor is a link's own address left on the screen then.
        assert_eq!(
            turned_away(&closed(gateway, open.as_bytes()), "busy"),
            "the preview gateway is busy: too many connections at once"
        );
        // One leaves and another takes its place: still the same burst.
        let mut held = held;
        drop(held.pop());
        let until = Instant::now() + Duration::from_secs(20);
        let taken = loop {
            let mut socket = TcpStream::connect(("127.0.0.1", gateway)).unwrap();
            // Past the 2 s a refused one has to say what it asks for.
            socket
                .set_read_timeout(Some(Duration::from_secs(4)))
                .unwrap();
            match socket.read(&mut [0u8; 64]) {
                // Told it's busy: the one that left isn't gone yet.
                Ok(_) => {}
                // Nothing: taken, waiting for its request.
                Err(_) => break socket,
            }
            assert!(Instant::now() < until, "a connection was never taken again");
            std::thread::sleep(Duration::from_millis(50));
        };
        held.push(taken);
        let answer = closed(gateway, get.as_bytes());
        assert_eq!(text(&answer), busy);
        assert_eq!(
            said(),
            burst,
            "one connection taken at the cap ends no burst"
        );
        drop(held);
        let mut tries = 0;
        while !text(&raw(gateway, &get)).starts_with("HTTP/1.1 200") {
            tries += 1;
            assert!(tries < 100, "served again once they left");
            std::thread::sleep(Duration::from_millis(100));
        }
        assert_eq!(said(), burst, "said once per burst");
    }
}

/// `count` connections to loopback `port`, open until it is killed, in a
/// program of their own: a test may have only 256 files open.
struct Held(std::process::Child);

impl Held {
    fn open(port: u16, count: usize) -> Self {
        Self::asking(port, count, "")
    }

    /// As [`Held::open`], each having sent `request`.
    fn asking(port: u16, count: usize, request: &str) -> Self {
        let script = "for ((n = 10; n < 10 + $2; n++)); do \
             eval \"exec $n<>/dev/tcp/127.0.0.1/$1\" || exit 1; \
             printf %s \"$3\" >&$n; done; echo held; read -r _";
        let mut child = Command::new("bash")
            .args(["-c", script, "held", &port.to_string(), &count.to_string()])
            .arg(request)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut said = [0u8; 5];
        let held = child.stdout.as_mut().unwrap().read_exact(&mut said);
        assert!(held.is_ok(), "{count} connections could not be held");
        Self(child)
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A page with more modules than its address has free places, each on a
/// connection of its own, as `tailscale serve` opens them, and slow: all
/// load, those past the cap once others end.
#[test]
fn a_page_with_more_modules_than_connections_loads_whole() {
    const HELD: usize = 98;
    const MODULES: usize = 90;
    let scratch = Scratch::new("gwpage");
    let (client, gateway) = serve_local(&scratch);
    let key = key_of(&scratch);
    let (listener, up) = bind_free();
    std::thread::spawn(move || {
        for mut socket in listener.incoming().flatten() {
            std::thread::spawn(move || {
                if read_request(&mut socket, &mut Vec::new()).is_some() {
                    std::thread::sleep(Duration::from_secs(1));
                    let _ = socket.write_all(KEEP_ALIVE_HEAD.as_bytes());
                    let _ = socket.write_all(b"ok");
                }
            });
        }
    });
    open_page(&client, gateway, up);
    let _held = Held::open(gateway, HELD);
    let request = format!(
        "GET /module.js HTTP/1.1\r\nHost: 127.0.0.1:{gateway}\r\nCookie: {}\r\n\r\n",
        cookies_of(&key, gateway, up)
    );
    let loading: Vec<_> = (0..MODULES)
        .map(|_| {
            let request = request.clone();
            std::thread::spawn(move || {
                let mut socket = connect(gateway);
                socket.write_all(request.as_bytes()).unwrap();
                read_some(&mut socket, "\r\n\r\nok")
            })
        })
        .collect();
    let failed: Vec<String> = loading
        .into_iter()
        .map(|module| module.join().unwrap())
        .filter(|answer| !answer.starts_with("HTTP/1.1 200 "))
        .collect();
    assert!(
        failed.is_empty(),
        "{} of {MODULES}: {failed:?}",
        failed.len()
    );
}

/// What left while it waited its turn is let go when that comes: what it
/// asked for, cancelled by then, never reaches the page's server.
#[test]
fn a_request_given_up_while_it_waits_never_reaches_the_page() {
    let scratch = Scratch::new("gwgone");
    let (client, gateway) = serve_local(&scratch);
    let key = key_of(&scratch);
    let upstream = Upstream::start();
    let up = upstream.port;
    open_page(&client, gateway, up);
    let ask = |line: &str, body: &str| {
        let mut socket = connect(gateway);
        let request = format!(
            "{line} HTTP/1.1\r\nHost: 127.0.0.1:{gateway}\r\nCookie: {}\r\n\
             Content-Length: {}\r\n\r\n{body}",
            cookies_of(&key, gateway, up),
            body.len()
        );
        socket.write_all(request.as_bytes()).unwrap();
        socket
    };
    let held = Held::open(gateway, 128);
    std::thread::sleep(Duration::from_millis(500));
    drop(ask("GET /gone", ""));
    drop(ask("POST /gone", "hi"));
    // Its body not all read with its head.
    drop(ask("POST /gone", &"x".repeat(12_000)));
    let _stays = ask("GET /stays", "");
    drop(held);
    let reached = upstream.next();
    assert!(reached.starts_with("GET /stays "), "{reached}");
    upstream.untouched();
}

/// What leaves while it waits its turn gives its place in the line back soon,
/// long before its wait is over, its request sent or not: another gets in and
/// is answered. What stays keeps its place and all it sent, whatever part of
/// its request that is; one that says it sends no more is taken as gone, as
/// while it is served.
#[test]
fn those_who_leave_while_they_wait_give_their_places_back() {
    let scratch = Scratch::new("gwleave");
    let gateway = free_port();
    // None is let go for having waited long.
    let wait = [("GENTLE_SHELL_SERVER_TEST_GATEWAY_WAIT_MS", "120000".into())];
    let client = serve(&scratch, free_port(), gateway, &["--web-local"], &wait);
    let key = key_of(&scratch);
    let (listener, up) = bind_free();
    // A page that answers nobody until told, then everyone. The system holds
    // what it doesn't take: a test may have only 256 files open.
    let (answer, answering) = mpsc::channel::<()>();
    let (sent, asked) = mpsc::channel();
    std::thread::spawn(move || {
        let taken: Vec<_> = listener.incoming().take(40).collect();
        let _ = answering.recv();
        drop(taken);
        for mut socket in listener.incoming().flatten() {
            if let Some((head, body)) = read_request(&mut socket, &mut Vec::new()) {
                let _ = sent.send((head.split(' ').nth(1).unwrap().to_string(), body));
                let _ = socket.write_all(UPSTREAM_ANSWER);
            }
        }
    });
    open_page(&client, gateway, up);
    let request = |line: &str, body: &str| {
        format!(
            "{line} HTTP/1.1\r\nHost: 127.0.0.1:{gateway}\r\nCookie: {}\r\n\
             Content-Length: {}\r\n\r\n{body}",
            cookies_of(&key, gateway, up),
            body.len()
        )
    };
    let ask = |sent: &str| {
        let mut socket = connect(gateway);
        socket.write_all(sent.as_bytes()).unwrap();
        socket
    };
    // Whether it is told at once that there is no place.
    let refused = |socket: &mut TcpStream| {
        let wait = Some(Duration::from_millis(500));
        socket.set_read_timeout(wait).unwrap();
        let refused = socket.read(&mut [0u8; 1]).is_ok();
        let wait = Some(Duration::from_secs(20));
        socket.set_read_timeout(wait).unwrap();
        refused
    };
    let served = Held::asking(gateway, 128, &request("GET /served", ""));
    // These stay: with part of a head, and with more than is kept of it.
    let begun = request("GET /begun", "");
    let (first, rest) = begun.split_at(30);
    let mut begun = ask(first);
    let long: String = (0..8000).map(|at| format!("{at:05}")).collect();
    let mut long_one = ask(&request("POST /long", &long));
    let mut half = ask(&request("GET /half", ""));
    half.shutdown(Shutdown::Write).unwrap();

    let gone = request("GET /gone", "");
    let mut leaving: Vec<Held> = (0..2).map(|_| Held::asking(gateway, 128, &gone)).collect();
    leaving.push(Held::open(gateway, 120));
    let mut more = Vec::new();
    loop {
        let mut socket = ask(&gone);
        if refused(&mut socket) {
            break;
        }
        more.push(socket);
        assert!(more.len() < 32, "never full");
    }
    drop((leaving, more));

    let left = Instant::now();
    let mut stays = loop {
        let mut socket = ask(&request("GET /stays", ""));
        if !refused(&mut socket) {
            break socket;
        }
        assert!(
            left.elapsed() < Duration::from_secs(10),
            "those who left keep their places"
        );
    };
    assert_eq!(half.read(&mut [0u8; 1]).ok(), Some(0), "closed, unanswered");

    answer.send(()).unwrap();
    drop(served);
    begun.write_all(rest.as_bytes()).unwrap();
    for socket in [&mut begun, &mut long_one, &mut stays] {
        let answer = read_some(socket, "\r\n\r\n");
        assert!(answer.starts_with("HTTP/1.1 207 "), "{answer}");
    }
    let mut asked: Vec<(String, String)> = asked.try_iter().collect();
    // Nor what nobody here asks: a program that looks at each port that opens.
    asked.retain(|(path, _)| path != "/served" && path != "/");
    asked.sort();
    let expected = [("/begun", ""), ("/long", &long), ("/stays", "")];
    let expected = expected.map(|(path, body)| (path.to_string(), body.to_string()));
    assert_eq!(asked, expected);
}

/// What waited its whole turn is still heard before it is told so: the rest
/// of its request's first line, sent after that, says that it opens a page.
#[test]
fn one_told_it_is_busy_after_waiting_is_still_heard() {
    let scratch = Scratch::new("gwheard");
    let gateway = free_port();
    let wait = [("GENTLE_SHELL_SERVER_TEST_GATEWAY_WAIT_MS", "3000".into())];
    let _client = serve(&scratch, free_port(), gateway, &["--web-local"], &wait);
    let _held = Held::open(gateway, 128);
    std::thread::sleep(Duration::from_millis(500));
    let mut opening = connect(gateway);
    opening.write_all(b"GET /__gentle/op").unwrap();
    // Looked at while it waited, then told: it has 2 s to say the rest.
    std::thread::sleep(Duration::from_millis(3900));
    opening
        .write_all(b"en?code=a HTTP/1.1\r\nHost: x\r\n\r\n")
        .unwrap();
    let answer = read_some(&mut opening, "\r\n\r\n");
    assert!(answer.starts_with("HTTP/1.1 303 "), "{answer}");
}

/// Each listener has a cap of its own, and a line of its own for what waits
/// past it: a page that uses up both at its address leaves the others theirs,
/// and phone access and stopping go on as ever. Past the line, 503 at once.
#[test]
fn a_page_with_every_connection_of_its_address_leaves_the_others_theirs() {
    let scratch = Scratch::new("gwcaps");
    let (phone, gateway) = (free_port(), free_port());
    // However long they take to open, none is let go meanwhile: what is served
    // waits for a page that never answers, and what waits has two minutes.
    let wait = [("GENTLE_SHELL_SERVER_TEST_GATEWAY_WAIT_MS", "120000".into())];
    let client = serve(&scratch, phone, gateway, &["--web-local"], &wait);
    let key = key_of(&scratch);
    let health = |listener: u16| status(&get_at(listener, "/__gentle/health", ""));
    let (listener, up) = bind_free();
    // The system holds the rest: it keeps 128 at most.
    let (_until_over, over) = mpsc::channel::<()>();
    std::thread::spawn(move || {
        let taken: Vec<_> = listener.incoming().take(40).collect();
        let _ = over.recv();
        drop((taken, listener));
    });
    open_page(&client, gateway, up);
    let request = format!(
        "GET / HTTP/1.1\r\nHost: 127.0.0.1:{gateway}\r\nCookie: {}\r\n\r\n",
        cookies_of(&key, gateway, up)
    );
    // 128 served, 384 waiting.
    let _served = Held::asking(gateway, 128, &request);
    let _waiting: Vec<Held> = (0..3).map(|_| Held::open(gateway, 128)).collect();
    // The system may break one of so many opened at once, and leave its place:
    // others take what is left, until one is told there is none.
    let mut more = Vec::new();
    loop {
        let mut socket = connect(gateway);
        let wait = Some(Duration::from_millis(500));
        socket.set_read_timeout(wait).unwrap();
        socket.write_all(request.as_bytes()).unwrap();
        if socket.read(&mut [0u8; 1]).is_ok() {
            break;
        }
        more.push(socket);
        assert!(more.len() < 16, "never full");
    }
    let asked = Instant::now();
    assert_eq!(health(gateway), 503);
    for listener in gateway + 1..gateway + 4 {
        assert_eq!(health(listener), 200, "{listener}");
    }
    assert_eq!(status(&get_at(phone, "/", "")), 404);
    assert!(asked.elapsed() < Duration::from_secs(5), "none waited");
    let stopping = Instant::now();
    client.send(&relay::share_links(false)).unwrap();
    assert_eq!(links_of(&client)["on"], false);
    assert!(stopping.elapsed() < Duration::from_secs(5), "{stopping:?}");
    assert!(TcpStream::connect(("127.0.0.1", gateway)).is_err());
}

/// Started where few files may be open (as macOS's 256), it takes more
/// connections than those allow and still makes links; its terminals keep the
/// limit it was started with.
#[test]
fn the_server_opens_the_files_its_connections_need() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let scratch = Scratch::new("gwfiles");
    let gateway = free_port();
    let started = Command::new("/bin/sh")
        .args([
            "-c",
            "ulimit -Sn 128 && exec \"$0\" \"$@\"",
            SERVER,
            "start",
        ])
        .arg(format!("--web={}", free_port()))
        .arg(format!("--web-gateway={gateway}"))
        .arg("--web-local")
        .env("GENTLE_SHELL_SERVER_DIR", scratch.0.join("state"))
        .env("GENTLE_SHELL_BIN", scratch.0.join("gentle-shell"))
        .env(
            "GENTLE_SHELL_TAILSCALE",
            stand_in_tailscale(&scratch, gateway),
        )
        .env("SHELL", "/bin/sh")
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let client = scratch.client();
    client.send(&relay::make_host(&[])).unwrap();
    assert_eq!(web_of(&client).error, None);

    // Every one is taken and answered, all open at once.
    let get = format!("GET /__gentle/health HTTP/1.1\r\nHost: 127.0.0.1:{gateway}\r\n");
    let mut held: Vec<TcpStream> = (0..30)
        .flat_map(|_| [gateway, gateway + 1, gateway + 2])
        .map(|port| {
            let mut socket = connect(port);
            socket.write_all(get.as_bytes()).unwrap();
            socket
        })
        .collect();
    let (_page, page) = bind_free();
    assert_eq!(goes_to(&get_at(gateway, &link_to(&client, page), "")), "/");

    client
        .send(
            &json!({"type": "terminal_open", "id": "t", "cwd": scratch.0, "rows": 24, "cols": 80}),
        )
        .unwrap();
    let next = |kind: &str| loop {
        let message = plain::first_message(&client, Duration::from_secs(20)).expect(kind);
        if message["type"] == kind {
            return message;
        }
    };
    let terminal = next("terminal_opened")["terminal"].clone();
    let ask = STANDARD.encode("echo files=$(ulimit -Sn).\n");
    client
        .send(&json!({"type": "terminal_input", "id": "i", "terminal": terminal, "data": ask}))
        .unwrap();
    let mut said = Vec::new();
    let files = loop {
        let data = next("terminal_output");
        said.extend(STANDARD.decode(data["data"].as_str().unwrap()).unwrap());
        // Past the echo of what was typed.
        let said = text(&said);
        let files = said.split("files=").skip(1).find_map(|rest| {
            let files = rest.split_once('.')?.0;
            files.parse::<u64>().ok()
        });
        if let Some(files) = files {
            break files;
        }
    };
    assert_eq!(files, 128);

    for socket in &mut held {
        socket.write_all(b"\r\n").unwrap();
        assert!(read_exactly(socket, 12).ends_with(" 200"));
    }
}

/// A request the dev server never answers is let go once its client
/// leaves: the dev server's connection is closed and the gateway's slot
/// freed, so 128 such requests left behind keep no other out.
#[test]
fn the_gateway_lets_go_of_requests_their_clients_left() {
    let scratch = Scratch::new("gwleft");
    let (client, gateway) = serve_local(&scratch);
    let key = key_of(&scratch);
    // Takes requests and never answers; counts those to `/left` (not
    // another server's probes) and their connections closed.
    let (listener, up) = bind_free();
    let counter = || Arc::new(AtomicUsize::new(0));
    let (heard, ended) = (counter(), counter());
    let (hearing, ending) = (heard.clone(), ended.clone());
    std::thread::spawn(move || {
        for mut socket in listener.incoming().flatten() {
            let (heard, ended) = (hearing.clone(), ending.clone());
            std::thread::spawn(move || {
                let Some((head, _)) = read_request(&mut socket, &mut Vec::new()) else {
                    return;
                };
                if !head.starts_with("GET /left ") {
                    return;
                }
                heard.fetch_add(1, Ordering::SeqCst);
                let mut chunk = [0u8; 1024];
                while matches!(socket.read(&mut chunk), Ok(read) if read > 0) {}
                ended.fetch_add(1, Ordering::SeqCst);
            });
        }
    });
    open_page(&client, gateway, up);
    let request = format!(
        "GET /left HTTP/1.1\r\nHost: 127.0.0.1:{gateway}\r\n\
         Cookie: __gentle_key={key}; __gentle_target_{gateway}={}\r\n\r\n",
        signed_target(&key, gateway, "this", up)
    );
    let left: Vec<TcpStream> = (0..128)
        .map(|_| {
            let mut socket = TcpStream::connect(("127.0.0.1", gateway)).unwrap();
            socket.write_all(request.as_bytes()).unwrap();
            socket
        })
        .collect();
    wait_for(
        "every request reaching the dev server",
        Duration::from_secs(30),
        || heard.load(Ordering::SeqCst) == 128,
    );
    assert_eq!(ended.load(Ordering::SeqCst), 0);
    drop(left);
    wait_for(
        "the dev server's connections closing",
        Duration::from_secs(10),
        || ended.load(Ordering::SeqCst) == 128,
    );
    let answer = raw(
        gateway,
        &format!("GET /__gentle/health HTTP/1.1\r\nHost: 127.0.0.1:{gateway}\r\n\r\n"),
    );
    assert_eq!(status(&answer), 200, "{}", text(&answer));
}

/// Phone access moved to another port while it serves: the gateway serves
/// on, refusing the new port as phone access's, and the old one, once
/// phone access has left it, is a preview like any other.
#[test]
fn the_gateway_follows_phone_access_to_another_port() {
    let scratch = Scratch::new("gwmove");
    let (old, gateway) = (free_port(), free_port());
    let client = serve(&scratch, old, gateway, &["--web-local"], &[]);
    let new = free_port();
    assert!(new != old && new != gateway, "{old} {new} {gateway}");
    let key = key_of(&scratch);
    let host = format!("Host: 127.0.0.1:{gateway}\r\n");
    let phones = |port: u16| {
        Err(format!(
            "port {port} can't be opened as a page: it is phone access's"
        ))
    };
    let proxied = |port: u16| {
        closed(
            gateway,
            format!(
                "GET /moved HTTP/1.1\r\n{host}Cookie: __gentle_key={key}; __gentle_target_{gateway}={}\r\n\
                 Connection: close\r\n\r\n",
                signed_target(&key, gateway, "this", port)
            )
            .as_bytes(),
        )
    };
    assert_eq!(ask_link(&client, old, "/"), phones(old));
    assert_eq!(status(&proxied(old)), 403);

    client.send(&json!({"type": "web", "port": new})).unwrap();
    let web = web_once(&client, Duration::from_secs(20), |web| web.port == new);
    assert_eq!(web.error, None);
    assert_eq!(
        web.gateway,
        Some(relay::GatewayStatus {
            enabled: true,
            port: gateway,
            on: true,
            error: None,
            ports: gateway_ports(gateway).collect(),
            left_out: Vec::new(),
        })
    );
    let answer = raw(
        gateway,
        &format!("GET /__gentle/health HTTP/1.1\r\n{host}\r\n"),
    );
    assert_eq!(status(&answer), 200, "{}", text(&answer));
    assert_eq!(ask_link(&client, new, "/"), phones(new));
    assert_eq!(status(&proxied(new)), 403);

    // Something else listening on the old port now is previewed.
    let until = Instant::now() + Duration::from_secs(10);
    let listener = loop {
        match TcpListener::bind(("127.0.0.1", old)) {
            Ok(listener) => break listener,
            Err(error) => assert!(Instant::now() < until, "port {old} stayed taken: {error}"),
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    std::thread::spawn(move || {
        for mut socket in listener.incoming().flatten() {
            if read_request(&mut socket, &mut Vec::new()).is_some() {
                let _ = socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nold");
            }
        }
    });
    open_page(&client, gateway, old);
    assert_eq!(
        text(&proxied(old)),
        "HTTP/1.1 200 OK\r\nContent-Length: 3\r\nCache-Control: no-store\r\nConnection: close\r\n\r\nold"
    );
}

/// The gateway can't take phone access's port.
#[test]
fn the_gateway_and_phone_access_take_different_ports() {
    let scratch = Scratch::new("gwsame");
    let port = free_port();
    let started = scratch
        .command("start")
        .arg(format!("--web={port}"))
        .arg(format!("--web-gateway={port}"))
        .output()
        .unwrap();
    assert!(!started.status.success(), "{started:?}");
    assert_eq!(
        text(&started.stderr),
        format!(
            "gentle-shell-server: --web-gateway={port}: the preview gateway needs another port \
             than phone access (--web={port})\n"
        )
    );
    assert!(TcpStream::connect(("127.0.0.1", port)).is_err());
}

/// The gateway whose port is taken says why in `hosting` (phone access
/// still serves), and `phone-url` says previews aren't available; once the
/// port is free, it serves on the next try, every 30 s with nothing asked.
/// Off with phone access, saying links need it.
#[test]
fn the_gateway_says_why_it_does_not_serve_while_its_port_is_taken() {
    let scratch = Scratch::new("gwtaken");
    let (phone, gateway) = (free_port(), free_port());
    let taken = TcpListener::bind(("127.0.0.1", gateway)).unwrap();
    let client = serve(&scratch, phone, gateway, &["--web-local"], &[]);
    client.send(&relay::web(None)).unwrap();
    let web = web_of(&client);
    assert_eq!((web.error.as_deref(), web.prefix.len()), (None, 64));
    let said = web.gateway.expect("hosting says how the gateway stands");
    assert_eq!((said.port, said.on), (gateway, false));
    let why = said.error.unwrap_or_default();
    assert!(
        why.contains(&format!("could not listen on 127.0.0.1 port {gateway}")),
        "{why}"
    );
    let url = scratch
        .command("phone-url")
        .env("GENTLE_SHELL_TAILSCALE", scratch.0.join("no-tailscale"))
        .output()
        .unwrap();
    assert!(url.status.success(), "{url:?}");
    let printed = text(&url.stdout);
    assert!(
        printed.ends_with(&format!(
            "\nLinks to this machine's pages are not available: {why}\n"
        )),
        "{printed}"
    );
    assert!(!printed.contains("--https="), "{printed}");

    drop(taken);
    // Tried again by itself, within its 30 s and some slack.
    let web = web_once(&client, Duration::from_secs(50), |web| {
        web.gateway.as_ref().is_some_and(|gateway| gateway.on)
    });
    assert_eq!(
        web.gateway,
        Some(relay::GatewayStatus {
            enabled: true,
            port: gateway,
            on: true,
            error: None,
            ports: gateway_ports(gateway).collect(),
            left_out: Vec::new(),
        })
    );
    let answer = raw(
        gateway,
        &format!("GET /__gentle/health HTTP/1.1\r\nHost: 127.0.0.1:{gateway}\r\n\r\n"),
    );
    assert_eq!(status(&answer), 200, "{}", text(&answer));

    client.send(&relay::web(Some(false))).unwrap();
    assert_eq!(
        web_of(&client).gateway,
        Some(relay::GatewayStatus {
            enabled: true,
            port: gateway,
            on: false,
            error: Some("sharing links needs phone access, which is off: switch it on too".into()),
            ports: Vec::new(),
            left_out: Vec::new(),
        })
    );
}

/// The gateway's port held by another program on `::1` alone is taken too:
/// it serves on neither address and says why, while phone access serves;
/// once the port is free, it serves on both.
#[test]
fn the_gateway_does_not_serve_while_its_port_is_taken_on_ipv6() {
    let scratch = Scratch::new("gwtaken6");
    let (phone, gateway) = (free_port(), free_port());
    let taken = match TcpListener::bind(("::1", gateway)) {
        Ok(taken) => taken,
        Err(error) => return eprintln!("skipped, no ::1 here: {error}"),
    };
    let client = serve(&scratch, phone, gateway, &["--web-local"], &[]);
    client.send(&relay::web(None)).unwrap();
    let web = web_of(&client);
    assert_eq!((web.error.as_deref(), web.prefix.len()), (None, 64));
    let said = web.gateway.expect("hosting says how the gateway stands");
    assert_eq!((said.port, said.on), (gateway, false));
    let why = said.error.unwrap_or_default();
    assert!(
        why.starts_with(&format!("could not listen on ::1 port {gateway}: ")),
        "{why}"
    );
    assert!(TcpStream::connect(("127.0.0.1", gateway)).is_err());

    drop(taken);
    client.send(&relay::web(Some(false))).unwrap();
    assert!(!web_of(&client).on);
    client.send(&relay::web(Some(true))).unwrap();
    assert_eq!(
        web_of(&client).gateway,
        Some(relay::GatewayStatus {
            enabled: true,
            port: gateway,
            on: true,
            error: None,
            ports: gateway_ports(gateway).collect(),
            left_out: Vec::new(),
        })
    );
    for address in ["127.0.0.1", "::1"] {
        let mut socket = TcpStream::connect((address, gateway)).unwrap();
        write!(
            socket,
            "GET /__gentle/health HTTP/1.1\r\nHost: localhost:{gateway}\r\n\r\n"
        )
        .unwrap();
        assert!(read_some(&mut socket, "}").starts_with("HTTP/1.1 200 "));
    }
}

/// Phone access switched, in a later run, to the port saved for the
/// gateway serves there, and the gateway says it can't, rather than being
/// tried there again and again; given another port, it serves.
#[test]
fn a_gateway_port_saved_as_phone_access_s_too_is_reported() {
    let scratch = Scratch::new("gwclash");
    let (phone, gateway) = (free_port(), free_port());
    let start = |args: &[String]| {
        let started = scratch
            .command("start")
            .args(args)
            .arg("--web-local")
            .output()
            .unwrap();
        assert!(started.status.success(), "{started:?}");
        let client = scratch.client();
        client.send(&relay::make_host(&[])).unwrap();
        let web = web_of(&client);
        assert_eq!((web.error.as_deref(), web.prefix.len()), (None, 64));
        (client, web)
    };
    let stop = || assert!(scratch.command("stop").output().unwrap().status.success());
    let (client, _) = start(&[format!("--web={phone}"), format!("--web-gateway={gateway}")]);
    drop(client);
    stop();

    // Each port saved by another run: the same one.
    let (client, web) = start(&[format!("--web={gateway}")]);
    assert_eq!(web.port, gateway);
    assert_eq!(
        web.gateway,
        Some(relay::GatewayStatus {
            enabled: true,
            port: gateway,
            on: false,
            error: Some(format!(
                "port {gateway} is phone access's too: start the server with \
                 --web-gateway=PORT to give links another"
            )),
            ports: Vec::new(),
            left_out: Vec::new(),
        })
    );
    // Phone access is what answers there.
    let answer = raw(
        gateway,
        &format!("GET /__gentle/health HTTP/1.1\r\nHost: 127.0.0.1:{gateway}\r\n\r\n"),
    );
    assert_ne!(status(&answer), 200, "{}", text(&answer));
    drop(client);
    stop();

    let (_client, web) = start(&[format!("--web-gateway={phone}")]);
    assert_eq!(
        web.gateway,
        Some(relay::GatewayStatus {
            enabled: true,
            port: phone,
            on: true,
            error: None,
            ports: gateway_ports(phone).collect(),
            left_out: Vec::new(),
        })
    );
}

/// A page the browser loads comes back as the dev server gives it, byte for
/// byte but for its connection's own headers and `no-store`, asked with the browser's own
/// `Accept-Encoding`.
#[test]
fn the_gateway_passes_pages_on_as_they_came() {
    let scratch = Scratch::new("gwpage");
    let upstream = Upstream::start();
    let (client, gateway) = serve_local(&scratch);
    let key = key_of(&scratch);
    open_page(&client, gateway, upstream.port);
    let chosen = signed_target(&key, gateway, "this", upstream.port);
    for (method, path) in [
        ("GET", "/doc"),
        ("GET", "/doc-chunked"),
        ("GET", "/doc-gzip"),
        ("GET", "/doc-missing"),
        ("HEAD", "/doc"),
    ] {
        let answer = closed(
            gateway,
            format!(
                "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{gateway}\r\n\
                 Cookie: __gentle_key={key}; __gentle_target_{gateway}={chosen}\r\n\
                 Sec-Fetch-Dest: document\r\nAccept: text/html,*/*;q=0.8\r\n\
                 Accept-Encoding: gzip, deflate, br\r\nConnection: close\r\n\r\n"
            )
            .as_bytes(),
        );
        let came = page_answer(method, path).unwrap();
        let head = came.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let mut expected = text(&came[..head])
            .replacen("\r\nConnection: keep-alive", "", 1)
            .into_bytes();
        expected.extend_from_slice(b"\r\nCache-Control: no-store\r\nConnection: close");
        expected.extend_from_slice(&came[head..]);
        assert!(answer == expected, "{method} {path}: {}", text(&answer));
        let asked = upstream.next();
        assert!(
            asked.contains("\r\nAccept-Encoding: gzip, deflate, br\r\n"),
            "{asked}"
        );
    }
    upstream.untouched();
}

fn read_some(socket: &mut TcpStream, end: &str) -> String {
    let mut got = Vec::new();
    let mut chunk = [0u8; 4096];
    while !text(&got).contains(end) {
        match socket.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(read) => got.extend_from_slice(&chunk[..read]),
        }
    }
    text(&got)
}

/// Behind `tailscale serve` (HTTPS, its `Host` kept), a request naming an
/// `Origin` other than the gateway's own as the browser sees it
/// (`https://<Host>`) gets 403, a WebSocket's and a POST's too, and never
/// reaches the dev server; its own page's WebSocket is upgraded, its
/// `Origin` rewritten as the dev server's own and no `Tailscale-*` header
/// passed on.
#[test]
fn the_gateway_checks_origins_as_tailscale_serve_sends_them() {
    let scratch = Scratch::new("gworigin");
    let upstream = Upstream::start();
    let (phone, gateway) = (free_port(), free_port());
    let client = serve(&scratch, phone, gateway, &[], &[]);
    let up = upstream.port;
    let key = key_of(&scratch);
    open_page(&client, gateway, up);
    let base = format!(
        "Host: box.tail1234.ts.net:8443\r\nX-Forwarded-Proto: https\r\n\
         Tailscale-User-Login: me@example.com\r\n\
         Cookie: __gentle_key={key}; __gentle_target_{gateway}={}\r\n",
        signed_target(&key, gateway, "this", up)
    );
    let ws = "Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: k\r\n";
    for origin in [
        "https://other.tail1234.ts.net",
        "https://box.tail1234.ts.net", // other port, same site
        "https://box.tail1234.ts.net:443",
        "http://box.tail1234.ts.net:8443",
        "https://box.tail1234.ts.net:8443.evil.example",
        "null",
    ] {
        for extra in ["", ws] {
            let answer = closed(
                gateway,
                format!("GET /hmr HTTP/1.1\r\n{base}Origin: {origin}\r\n{extra}\r\n").as_bytes(),
            );
            assert_eq!(status(&answer), 403, "{origin} {extra}");
        }
        let answer = closed(
            gateway,
            format!("POST /api HTTP/1.1\r\n{base}Origin: {origin}\r\nContent-Length: 2\r\n\r\nhi")
                .as_bytes(),
        );
        assert_eq!(status(&answer), 403, "{origin}");
    }
    upstream.untouched();
    // Own origin: WS upgraded, Origin rewritten.
    let mut socket = TcpStream::connect(("127.0.0.1", gateway)).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    write!(
        socket,
        "GET /hmr HTTP/1.1\r\n{base}Origin: https://box.tail1234.ts.net:8443\r\n{ws}\r\n"
    )
    .unwrap();
    let got = read_some(&mut socket, "hello");
    assert!(got.starts_with("HTTP/1.1 101"), "{got}");
    let head = upstream.next();
    assert!(
        head.contains(&format!("\r\nOrigin: http://localhost:{up}\r\n")),
        "{head}"
    );
    assert!(!head.to_ascii_lowercase().contains("tailscale-"), "{head}");
}

/// The gateway's key (`<state>/gateway-key`, owner-only) opens nothing in an
/// address; a link's code sets
/// the key's cookie beside the preview's (`Secure` behind HTTPS). Every
/// proxied request needs that cookie, a WebSocket's too, else 404 with
/// nothing forwarded; it never reaches the dev server, other cookies do.
/// Health needs none. The key stays across restarts and is
/// made anew once its file is deleted.
#[test]
fn the_gateway_lets_in_only_with_its_key() {
    let scratch = Scratch::new("gwkey");
    let upstream = Upstream::start();
    let (phone, gateway) = (free_port(), free_port());
    let client = serve(&scratch, phone, gateway, &["--web-local"], &[]);
    let up = upstream.port;
    let key = key_of(&scratch);
    let mode = std::fs::metadata(key_file(&scratch))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600, "{mode:o}");
    let host = format!("Host: 127.0.0.1:{gateway}\r\n");
    let get = |target: &str, headers: &str| {
        closed(
            gateway,
            format!("GET {target} HTTP/1.1\r\n{host}{headers}\r\n").as_bytes(),
        )
    };
    let not_found = |answer: &[u8], what: &str| {
        assert_eq!(status(answer), 404, "{what}: {}", text(answer));
        assert_eq!(body(answer), r#"{"error":"not found"}"#, "{what}");
        assert!(
            !text(answer).to_ascii_lowercase().contains("set-cookie"),
            "{what}: {}",
            text(answer)
        );
    };
    let last = if key.ends_with('0') { '1' } else { '0' };
    let wrong = format!("{}{last}", &key[..63]);

    // Opening: with a link's code, never with the key.
    let no_code = |answer: &[u8], what: &str| {
        assert_eq!(turned_away(answer, "code"), "not found", "{what}");
    };
    let named = format!("/__gentle/open?machine=this&port={up}");
    for target in [
        format!("{named}&key={key}"),
        format!("{named}&code={key}"),
        format!("/__gentle/open?code={key}"),
        "/__gentle/open?code=".to_string(),
        "/__gentle/open?".to_string(),
        named,
    ] {
        no_code(&get(&target, ""), &target);
        no_code(
            &get(&target, &format!("Cookie: __gentle_key={key}\r\n")),
            &target,
        );
    }
    not_found(&get("/__gentle/open", ""), "nothing asked");
    let answer = get(&link_to(&client, up), "");
    let said = text(&answer);
    assert_eq!(goes_to(&answer), "/");
    assert!(
        said.contains(&format!(
            "\r\nSet-Cookie: __gentle_target_{gateway}={}; Path=/; HttpOnly; SameSite=Lax\r\n",
            signed_target(&key, gateway, "this", up)
        )),
        "{said}"
    );
    assert!(
        said.contains(&format!(
            "\r\nSet-Cookie: __gentle_key={key}; Path=/; HttpOnly; SameSite=Lax\r\n"
        )),
        "{said}"
    );
    // Behind tailscale serve's HTTPS, only over HTTPS.
    let answer = get(&link_to(&client, up), "X-Forwarded-Proto: https\r\n");
    assert!(
        text(&answer).contains(&format!(
            "\r\nSet-Cookie: __gentle_key={key}; Path=/; HttpOnly; SameSite=Lax; Secure\r\n"
        )),
        "{}",
        text(&answer)
    );

    // A preview chosen, but no key, or another: nothing forwarded, by any
    // method, a WebSocket neither.
    let target = format!(
        "__gentle_target_{gateway}={}",
        signed_target(&key, gateway, "this", up)
    );
    for cookie in [
        format!("Cookie: {target}\r\n"),
        format!("Cookie: {target}; __gentle_key={wrong}\r\n"),
        format!("Cookie: {target}; __gentle_key=\r\n"),
        format!("Cookie: {target}; x__gentle_key={key}\r\n"),
        format!("Cookie: {target}; __gentle_key={}\r\n", &key[..63]),
    ] {
        not_found(&get("/", &cookie), &cookie);
        not_found(&get(&format!("/?key={key}"), &cookie), &cookie);
        not_found(
            &get(
                "/hmr",
                &format!("{cookie}Upgrade: websocket\r\nConnection: Upgrade\r\n"),
            ),
            &cookie,
        );
        not_found(
            &closed(
                gateway,
                format!("POST /api HTTP/1.1\r\n{host}{cookie}Content-Length: 5\r\n\r\nhello")
                    .as_bytes(),
            ),
            &cookie,
        );
    }
    upstream.untouched();
    // Health reveals nothing: no key needed.
    let answer = get("/__gentle/health", "");
    assert_eq!(status(&answer), 200, "{}", text(&answer));

    // With the key: forwarded without it, other cookies kept; in a Cookie
    // header of its own too.
    let answer = get(
        "/x",
        &format!("Cookie: a=1; __gentle_key={key}; {target}; b=2\r\n"),
    );
    assert_eq!(answer, CLOSED_ANSWER, "{}", text(&answer));
    let forwarded = upstream.next();
    assert!(
        forwarded.contains("\r\nCookie: a=1; b=2\r\n"),
        "{forwarded}"
    );
    assert!(!forwarded.contains(&key), "{forwarded}");
    let answer = get(
        "/x",
        &format!("Cookie: {target}\r\nCookie: __gentle_key={key}\r\n"),
    );
    assert_eq!(answer, CLOSED_ANSWER, "{}", text(&answer));
    let forwarded = upstream.next();
    assert!(!forwarded.contains("Cookie"), "{forwarded}");
    let mut socket = TcpStream::connect(("127.0.0.1", gateway)).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    write!(
        socket,
        "GET /hmr HTTP/1.1\r\n{host}Cookie: __gentle_key={key}; {target}\r\n\
         Upgrade: websocket\r\nConnection: Upgrade\r\n\r\n"
    )
    .unwrap();
    assert!(read_some(&mut socket, "hello").starts_with("HTTP/1.1 101"));
    assert!(!upstream.next().contains(&key));
    drop(socket);

    // Started again: the same key, the phone's cookie still good.
    drop(client);
    assert!(scratch.command("stop").output().unwrap().status.success());
    let client = serve(&scratch, phone, gateway, &["--web-local"], &[]);
    assert_eq!(key_of(&scratch), key);
    let with = |key: &str| {
        format!(
            "Cookie: __gentle_key={key}; __gentle_target_{gateway}={}\r\n",
            signed_target(key, gateway, "this", up)
        )
    };
    assert_eq!(get("/x", &with(&key)), CLOSED_ANSWER);
    upstream.next();

    // Its file deleted: another key, and the old one is refused.
    drop(client);
    assert!(scratch.command("stop").output().unwrap().status.success());
    std::fs::remove_file(key_file(&scratch)).unwrap();
    let _client = serve(&scratch, phone, gateway, &["--web-local"], &[]);
    let rotated = key_of(&scratch);
    assert_ne!(rotated, key);
    not_found(&get("/x", &with(&key)), "the old key");
    // The preview chosen under the old key isn't one under the new.
    let answer = get(
        "/x",
        &format!("Cookie: __gentle_key={rotated}; {target}\r\n"),
    );
    assert_eq!(status(&answer), 409, "{}", text(&answer));
    upstream.untouched();
    assert_eq!(get("/x", &with(&rotated)), CLOSED_ANSWER);
    upstream.next();
    let mode = std::fs::metadata(key_file(&scratch))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600, "{mode:o}");
}

/// The preview is the one the gateway signed: a `__gentle_target` it didn't
/// sign (a previewed page's script can set one for a path of its own, which
/// the browser sends first) is passed over for the first one it did, and
/// with none it signed no preview is chosen (409). Either way, nothing
/// reaches the port a forged one names.
#[test]
fn the_gateway_previews_only_what_it_signed() {
    let scratch = Scratch::new("gwsign");
    let (real, other) = (Upstream::start(), Upstream::start());
    let (client, gateway) = serve_local(&scratch);
    let key = key_of(&scratch);
    open_page(&client, gateway, real.port);
    let host = format!("Host: 127.0.0.1:{gateway}\r\n");
    let get = |cookies: &str| {
        closed(
            gateway,
            format!("GET /x HTTP/1.1\r\n{host}Cookie: __gentle_key={key}\r\n{cookies}\r\n")
                .as_bytes(),
        )
    };
    let chosen = signed_target(&key, gateway, "this", real.port);
    let (_, signature) = chosen.rsplit_once(':').unwrap();
    let last = if key.ends_with('0') { '1' } else { '0' };
    let wrong = format!("{}{last}", &key[..63]);
    let forged = [
        // Unsigned, as a page's script can set it.
        format!("this:{}", other.port),
        // The real signature on another port.
        format!("this:{}:{signature}", other.port),
        // Signed with another key.
        signed_target(&wrong, gateway, "this", other.port),
    ];

    // A forged one first, the gateway's own after it: the gateway's.
    for forged in &forged {
        for cookies in [
            format!(
                "Cookie: __gentle_target_{gateway}={forged}; __gentle_target_{gateway}={chosen}\r\n"
            ),
            format!(
                "Cookie: __gentle_target_{gateway}={forged}\r\nCookie: __gentle_target_{gateway}={chosen}\r\n"
            ),
        ] {
            let answer = get(&cookies);
            assert_eq!(answer, CLOSED_ANSWER, "{cookies}: {}", text(&answer));
            let forwarded = real.next();
            assert!(
                forwarded.starts_with(&format!(
                    "GET /x HTTP/1.1\r\nHost: localhost:{}\r\n",
                    real.port
                )),
                "{forwarded}"
            );
            assert!(!forwarded.contains("__gentle_target"), "{forwarded}");
        }
    }
    other.untouched();

    // Only forged ones: no preview chosen, and nothing forwarded.
    let all = format!(
        "Cookie: __gentle_target_{gateway}={}\r\n",
        forged.join(&format!("; __gentle_target_{gateway}="))
    );
    for cookies in forged
        .iter()
        .map(|forged| format!("Cookie: __gentle_target_{gateway}={forged}\r\n"))
        .chain([all])
    {
        let answer = get(&cookies);
        assert_eq!(status(&answer), 409, "{cookies}: {}", text(&answer));
        assert!(
            body(&answer).contains("No page is chosen here"),
            "{}",
            text(&answer)
        );
    }
    real.untouched();
    other.untouched();
}

/// The order the gateway checks a proxied request in: its `Origin` (403),
/// then its key (404), then a preview it signed (409), each before anything
/// is forwarded; a signature only as the gateway writes it (64 lowercase hex
/// digits, of the machine and port exactly as written), and its cookies
/// dropped however they are spaced or whether or not they carry a value.
#[test]
fn the_gateway_checks_origin_before_key_and_signatures_strictly() {
    let scratch = Scratch::new("gwstrict");
    let (real, other) = (Upstream::start(), Upstream::start());
    let (client, gateway) = serve_local(&scratch);
    let key = key_of(&scratch);
    open_page(&client, gateway, real.port);
    let host = format!("Host: 127.0.0.1:{gateway}\r\n");
    let get = |h: &str| {
        closed(
            gateway,
            format!("GET /x HTTP/1.1\r\n{host}{h}\r\n").as_bytes(),
        )
    };
    assert_eq!(status(&get("Origin: https://evil.example\r\n")), 403);
    assert_eq!(status(&get("")), 404);
    let chosen = signed_target(&key, gateway, "this", real.port);
    let sig = signed_target(&key, gateway, "this", other.port);
    let (_, sig) = sig.rsplit_once(':').unwrap();
    for forged in [
        format!("this:{}:{}", other.port, sig.to_ascii_uppercase()),
        format!("this:{}:{}", other.port, &sig[..63]),
        format!("this:{}:{sig}0", other.port),
        format!("t%68is:{}:{sig}", other.port),
        format!("this:0{}:{sig}", other.port),
    ] {
        let a = get(&format!(
            "Cookie: __gentle_key={key}; __gentle_target_{gateway}={forged}\r\n"
        ));
        assert_eq!(status(&a), 409, "{forged}: {}", text(&a));
    }
    other.untouched();
    let a = get(&format!(
        "Cookie: a=1;__gentle_key={key};__gentle_target_{gateway}={chosen};b=2\r\n"
    ));
    assert_eq!(a, CLOSED_ANSWER);
    assert!(real.next().contains("\r\nCookie: a=1; b=2\r\n"));
    let a = get(&format!(
        "Cookie: __gentle_key ={key}; __gentle_target_{gateway} ={chosen}; __gentle_key\r\n"
    ));
    assert_eq!(a, CLOSED_ANSWER);
    assert!(!real.next().to_ascii_lowercase().contains("cookie"));
}

/// No service worker runs through the gateway: a request that says it
/// fetches one (`Service-Worker`, any case, any value, as browsers send
/// `Service-Worker: script` for a worker's script) gets 403 once let in,
/// keyed and with a preview chosen, and nothing reaches the dev server. A
/// worker at the gateway's root would see the code in the phone's next
/// `/__gentle/open`. The same request without it is the preview's.
#[test]
fn the_gateway_runs_no_service_worker() {
    let scratch = Scratch::new("gwsw");
    let upstream = Upstream::start();
    let (client, gateway) = serve_local(&scratch);
    let key = key_of(&scratch);
    open_page(&client, gateway, upstream.port);
    let host = format!("Host: 127.0.0.1:{gateway}\r\n");
    let target = signed_target(&key, gateway, "this", upstream.port);
    let get = |headers: &str| {
        closed(
            gateway,
            format!("GET /sw.js HTTP/1.1\r\n{host}{headers}\r\n").as_bytes(),
        )
    };
    let keyed = format!("Cookie: __gentle_key={key}; __gentle_target_{gateway}={target}\r\n");
    for worker in [
        "Service-Worker: script\r\n",
        "service-worker: script\r\n",
        "SERVICE-WORKER: anything\r\n",
        "Service-Worker:\r\n",
    ] {
        let answer = get(&format!("{keyed}{worker}"));
        assert_eq!(status(&answer), 403, "{worker}: {}", text(&answer));
        assert_eq!(
            body(&answer),
            r#"{"error":"service workers don't run in previews"}"#,
            "{worker}"
        );
        // Its WebSocket neither.
        let answer = get(&format!(
            "{keyed}{worker}Upgrade: websocket\r\nConnection: Upgrade\r\n"
        ));
        assert_eq!(status(&answer), 403, "{worker}: {}", text(&answer));
    }
    // The checks before it come first: another site's, no key, no preview.
    let worker = "Service-Worker: script\r\n";
    let answer = get(&format!("{keyed}Origin: https://evil.example\r\n{worker}"));
    assert_eq!(status(&answer), 403, "{}", text(&answer));
    assert_eq!(
        body(&answer),
        r#"{"error":"the gateway answers only its own pages"}"#
    );
    let answer = get(&format!(
        "Cookie: __gentle_target_{gateway}={target}\r\n{worker}"
    ));
    assert_eq!(status(&answer), 404, "{}", text(&answer));
    let answer = get(&format!("Cookie: __gentle_key={key}\r\n{worker}"));
    assert_eq!(status(&answer), 409, "{}", text(&answer));
    upstream.untouched();

    let answer = get(&keyed);
    assert_eq!(answer, CLOSED_ANSWER, "{}", text(&answer));
    let forwarded = upstream.next();
    assert!(
        forwarded.starts_with(&format!(
            "GET /sw.js HTTP/1.1\r\nHost: localhost:{}\r\n",
            upstream.port
        )),
        "{forwarded}"
    );
}

/// A connection carries one request after another while the request lets
/// it (HTTP/1.1 without `Connection: close`) and its answer's end is known
/// (by length, chunked, or no body): each answer passed on without
/// `Connection: close`, each request checked anew as the first was, sent
/// once the last was answered or all at once (pipelined). Any refusal
/// closes it, and no request behind it gets past its checks. It also closes
/// after an answer that ends only with its close, an HTTP/1.0 request or
/// answer, an upgrade, the gateway's own answers, and once idle for 5 s.
#[test]
fn the_gateway_keeps_a_connection_and_checks_every_request_on_it() {
    let scratch = Scratch::new("gwkeep");
    let upstream = Upstream::start();
    let (phone, gateway) = (free_port(), free_port());
    let client = serve(&scratch, phone, gateway, &["--web-local"], &[]);
    let up = upstream.port;
    let key = key_of(&scratch);
    open_page(&client, gateway, up);
    let chosen = signed_target(&key, gateway, "this", up);
    let host = format!("Host: 127.0.0.1:{gateway}\r\n");
    let keyed = format!("Cookie: a=1; __gentle_key={key}; __gentle_target_{gateway}={chosen}\r\n");
    let request = |method: &str, path: &str, more: &str| {
        format!("{method} {path} HTTP/1.1\r\n{host}{keyed}{more}\r\n")
    };
    let forwarded = |method: &str, path: &str, more: &str| {
        format!(
            "{method} {path} HTTP/1.1\r\nHost: localhost:{up}\r\nCookie: a=1\r\n{more}\
             Connection: close\r\n\r\n"
        )
    };
    let kept = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nCache-Control: no-store\r\n\r\nok";
    let chunked = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nCache-Control: no-store\r\n\r\n\
                   3;x=y\r\nabc\r\n0\r\nX-Trailer: t\r\n\r\n";
    let length = "Content-Length: 5\r\n";
    let by_chunks = "Transfer-Encoding: chunked\r\n";

    // One after another on one connection, each forwarded as made on this
    // machine and answered, the connection kept.
    let mut socket = connect(gateway);
    for (sent, answer, reached) in [
        (
            request("GET", "/keepalive", ""),
            kept.to_string(),
            forwarded("GET", "/keepalive", ""),
        ),
        (
            request("GET", "/chunked", ""),
            chunked.to_string(),
            forwarded("GET", "/chunked", ""),
        ),
        (
            format!("{}hello", request("POST", "/keepalive", length)),
            kept.to_string(),
            format!("{}hello", forwarded("POST", "/keepalive", length)),
        ),
        (
            format!(
                "{}5\r\nhello\r\n0\r\n\r\n",
                request("POST", "/keepalive", by_chunks)
            ),
            kept.to_string(),
            format!(
                "{}5\r\nhello\r\n0\r\n\r\n",
                forwarded("POST", "/keepalive", by_chunks)
            ),
        ),
        (
            request("HEAD", "/keepalive", ""),
            "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nCache-Control: no-store\r\n\r\n".to_string(),
            forwarded("HEAD", "/keepalive", ""),
        ),
    ] {
        socket.write_all(sent.as_bytes()).unwrap();
        assert_eq!(read_exactly(&mut socket, answer.len()), answer);
        assert_eq!(upstream.next(), reached);
        open_and_quiet(&mut socket);
    }
    // All at once: each in turn.
    let mut socket = connect(gateway);
    socket
        .write_all(
            format!(
                "{}{}{}",
                request("GET", "/keepalive", ""),
                request("GET", "/chunked", ""),
                request("GET", "/keepalive", "")
            )
            .as_bytes(),
        )
        .unwrap();
    let all = format!("{kept}{chunked}{kept}");
    assert_eq!(read_exactly(&mut socket, all.len()), all);
    for path in ["/keepalive", "/chunked", "/keepalive"] {
        assert_eq!(upstream.next(), forwarded("GET", path, ""));
    }
    open_and_quiet(&mut socket);
    drop(socket);

    // Behind a good request, one that isn't let in alone: refused, the
    // connection closed, nothing of it forwarded; sent once the first was
    // answered, or right behind it.
    let last = if key.ends_with('0') { '1' } else { '0' };
    let wrong = format!("{}{last}", &key[..63]);
    let other = free_port();
    let cookie = |key: &str, target: &str| {
        format!(
            "GET /x HTTP/1.1\r\n{host}Cookie: __gentle_key={key}; __gentle_target_{gateway}={target}\r\n\r\n"
        )
    };
    for (bad, refused) in [
        (
            format!("GET /x HTTP/1.1\r\n{host}Cookie: __gentle_target_{gateway}={chosen}\r\n\r\n"),
            refusal(404, "not found"),
        ),
        (cookie(&wrong, &chosen), refusal(404, "not found")),
        (
            request("GET", "/x", "Origin: https://evil.example\r\n"),
            refusal(403, "the gateway answers only its own pages"),
        ),
        (cookie(&key, &format!("this:{other}")), no_preview()),
        (
            cookie(&key, &signed_target(&wrong, gateway, "this", other)),
            no_preview(),
        ),
        (
            cookie(&key, &signed_target(&key, gateway, "this", phone)),
            refusal(
                403,
                &format!("port {phone} can't be opened as a page: it is phone access's"),
            ),
        ),
        (
            request("GET", "/sw.js", "Service-Worker: script\r\n"),
            refusal(403, "service workers don't run in previews"),
        ),
        (
            request("POST", "/x", "Content-Length: 5\r\nContent-Length: 6\r\n"),
            refusal(400, "a body whose length can't be told"),
        ),
        (
            request(
                "POST",
                "/x",
                "Transfer-Encoding: chunked\r\nContent-Length: 5\r\n",
            ),
            refusal(400, "a body whose length can't be told"),
        ),
        (
            format!("GET http://127.0.0.1:{up}/ HTTP/1.1\r\n{host}{keyed}\r\n"),
            refusal(400, "only a path on this server is served"),
        ),
    ] {
        let first = request("GET", "/keepalive", "");
        // One more behind it, which must never be read either.
        let behind = request("GET", "/keepalive", "");
        let answer = closed(gateway, format!("{first}{bad}{behind}").as_bytes());
        assert_eq!(text(&answer), format!("{kept}{refused}"), "{bad}");
        assert_eq!(upstream.next(), forwarded("GET", "/keepalive", ""), "{bad}");

        let mut socket = connect(gateway);
        socket.write_all(first.as_bytes()).unwrap();
        assert_eq!(read_exactly(&mut socket, kept.len()), kept);
        assert_eq!(upstream.next(), forwarded("GET", "/keepalive", ""), "{bad}");
        socket.write_all(bad.as_bytes()).unwrap();
        let mut rest = Vec::new();
        socket.read_to_end(&mut rest).unwrap();
        assert_eq!(text(&rest), refused, "{bad}");
    }
    upstream.untouched();

    // Closed after the answer, the request behind it never read: one that
    // ends only with its close, `Connection: close`, HTTP/1.0 either way,
    // an upgrade the dev server refused, the gateway's own answers.
    let behind = request("GET", "/keepalive", "");
    let closed_keep = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nCache-Control: no-store\r\nConnection: close\r\n\r\nok";
    for (sent, expected, forwards) in [
        (
            request("GET", "/until-closed", ""),
            text(CLOSED_ANSWER),
            true,
        ),
        (
            request("GET", "/keepalive", "Connection: close\r\n"),
            closed_keep.to_string(),
            true,
        ),
        (
            request("GET", "/keepalive", "Connection: keep-alive, Close\r\n"),
            closed_keep.to_string(),
            true,
        ),
        (
            format!("GET /keepalive HTTP/1.0\r\n{host}{keyed}\r\n"),
            closed_keep.to_string(),
            true,
        ),
        (
            request("GET", "/http10", ""),
            "HTTP/1.0 200 OK\r\nContent-Length: 2\r\nCache-Control: no-store\r\nConnection: close\r\n\r\nok".to_string(),
            true,
        ),
        (
            request(
                "GET",
                "/no-upgrade",
                "Upgrade: websocket\r\nConnection: Upgrade\r\n",
            ),
            "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n".to_string(),
            true,
        ),
        (
            request("GET", "/__gentle/health", ""),
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\n\
             Cache-Control: no-store\r\nX-Frame-Options: DENY\r\nConnection: close\r\n\r\n{\"ok\":true}"
                .to_string(),
            false,
        ),
    ] {
        let answer = closed(gateway, format!("{sent}{behind}").as_bytes());
        assert_eq!(text(&answer), expected, "{sent}");
        if forwards {
            let reached = upstream.next();
            let line = sent.split(" HTTP/").next().unwrap();
            assert!(
                reached.starts_with(&format!("{line} HTTP/1.1\r\n")),
                "{reached}"
            );
        }
        upstream.untouched();
    }

    // Idle for 5 s once answered: closed, with nothing said.
    let mut socket = connect(gateway);
    socket
        .write_all(request("GET", "/keepalive", "").as_bytes())
        .unwrap();
    assert_eq!(read_exactly(&mut socket, kept.len()), kept);
    upstream.next();
    let began = Instant::now();
    let mut rest = Vec::new();
    socket.read_to_end(&mut rest).unwrap();
    assert_eq!(text(&rest), "");
    let idle = began.elapsed();
    assert!(
        idle >= Duration::from_secs(4) && idle < Duration::from_secs(15),
        "{idle:?}"
    );
}

/// The dev server must begin its answer within the gateway's deadline (5
/// minutes; a debug build's server takes another from
/// `GENTLE_SHELL_SERVER_TEST_GATEWAY_ANSWER_MS`, 3 s here): past it, 504
/// and its connection closed. The deadline starts once the request is all
/// sent, so an upload that takes longer is still answered. A client that
/// says it sends no more (a half-close) while it waits is taken as gone:
/// its dev server's connection is closed and it gets no answer.
#[test]
fn the_gateway_answers_504_past_its_deadline_counted_from_the_whole_request() {
    let scratch = Scratch::new("gwlate");
    let upstream = Upstream::start();
    // Takes requests and never answers; counts those to `/late` (not
    // another server's probes) and their connections closed.
    let (listener, silent) = bind_free();
    let counter = || Arc::new(AtomicUsize::new(0));
    let (heard, ended) = (counter(), counter());
    let (hearing, ending) = (heard.clone(), ended.clone());
    std::thread::spawn(move || {
        for mut socket in listener.incoming().flatten() {
            let (heard, ended) = (hearing.clone(), ending.clone());
            std::thread::spawn(move || {
                let Some((head, _)) = read_request(&mut socket, &mut Vec::new()) else {
                    return;
                };
                if !head.starts_with("GET /late ") {
                    return;
                }
                heard.fetch_add(1, Ordering::SeqCst);
                let mut chunk = [0u8; 1024];
                while matches!(socket.read(&mut chunk), Ok(read) if read > 0) {}
                ended.fetch_add(1, Ordering::SeqCst);
            });
        }
    });
    let (phone, gateway) = (free_port(), free_port());
    let client = serve(
        &scratch,
        phone,
        gateway,
        &["--web-local"],
        &[(
            "GENTLE_SHELL_SERVER_TEST_GATEWAY_ANSWER_MS",
            PathBuf::from("3000"),
        )],
    );
    let key = key_of(&scratch);
    open_page(&client, gateway, silent);
    let host = format!("Host: 127.0.0.1:{gateway}\r\n");
    let late = format!(
        "GET /late HTTP/1.1\r\n{host}Cookie: __gentle_key={key}; __gentle_target_{gateway}={}\r\n\r\n",
        signed_target(&key, gateway, "this", silent)
    );

    let began = Instant::now();
    let answer = closed(gateway, late.as_bytes());
    assert_eq!(
        text(&answer),
        refusal(
            504,
            &format!("port {silent} of this machine did not begin its answer within 3 seconds")
        )
    );
    assert!(began.elapsed() >= Duration::from_secs(3));
    wait_for(
        "the late dev server's connection closing",
        Duration::from_secs(10),
        || ended.load(Ordering::SeqCst) == 1,
    );

    // Said it sends no more: gone, never answered, the dev server's
    // connection closed (before the deadline, or it would get 504).
    let mut socket = connect(gateway);
    socket.write_all(late.as_bytes()).unwrap();
    wait_for(
        "the request reaching the dev server",
        Duration::from_secs(10),
        || heard.load(Ordering::SeqCst) == 2,
    );
    socket.shutdown(Shutdown::Write).unwrap();
    let mut rest = Vec::new();
    socket.read_to_end(&mut rest).unwrap();
    assert_eq!(text(&rest), "");
    wait_for(
        "the left request's dev server connection closing",
        Duration::from_secs(10),
        || ended.load(Ordering::SeqCst) == 2,
    );

    // An upload that takes longer than the deadline: answered.
    open_page(&client, gateway, upstream.port);
    let mut socket = connect(gateway);
    socket
        .write_all(
            format!(
                "POST /keepalive HTTP/1.1\r\n{host}Cookie: __gentle_key={key}; __gentle_target_{gateway}={}\r\n\
                 Content-Length: 10\r\nConnection: close\r\n\r\nhello",
                signed_target(&key, gateway, "this", upstream.port)
            )
            .as_bytes(),
        )
        .unwrap();
    std::thread::sleep(Duration::from_millis(4500));
    socket.write_all(b"world").unwrap();
    let mut answer = Vec::new();
    socket.read_to_end(&mut answer).unwrap();
    assert_eq!(
        text(&answer),
        "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nCache-Control: no-store\r\nConnection: close\r\n\r\nok"
    );
    assert!(upstream.next().ends_with("\r\n\r\nhelloworld"));
}

/// An interim answer (1xx) isn't the answer: once passed on, the final one
/// not beginning in time still gets 504, and its connection closed.
#[test]
fn the_gateway_answers_504_after_an_interim_answer_too() {
    let scratch = Scratch::new("gwinterim");
    let interim = |path: &str| match path {
        "/hinted" => "HTTP/1.1 103 Early Hints\r\nLink: </a.css>; rel=preload\r\n\r\n",
        _ => "HTTP/1.1 100 Continue\r\n\r\n",
    };
    let (port, _heads, ended) = dev_server(move |path, _| interim(path).into());
    let gateway = free_port();
    let client = serve(
        &scratch,
        free_port(),
        gateway,
        &["--web-local"],
        &[(
            "GENTLE_SHELL_SERVER_TEST_GATEWAY_ANSWER_MS",
            PathBuf::from("1000"),
        )],
    );
    let key = key_of(&scratch);
    open_page(&client, gateway, port);
    for (at, path) in ["/hinted", "/continued"].into_iter().enumerate() {
        let answer = closed(
            gateway,
            format!(
                "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{gateway}\r\n\
                 Cookie: __gentle_key={key}; __gentle_target_{gateway}={}\r\n\r\n",
                signed_target(&key, gateway, "this", port)
            )
            .as_bytes(),
        );
        let late = format!("port {port} of this machine did not begin its answer within 1 second");
        assert_eq!(
            text(&answer),
            format!("{}{}", interim(path), refusal(504, &late))
        );
        wait_for(
            "the late dev server's connection closing",
            Duration::from_secs(10),
            || ended.load(Ordering::SeqCst) == at + 1,
        );
    }
}

/// A chunked body that isn't one (a size that isn't a number, or a size's
/// line too long): the request is refused at once, the client told why, the
/// dev server's connection closed though it still waits for the rest, and
/// nothing behind it read. Nor does it cut an answer already begun.
#[test]
fn the_gateway_cuts_the_dev_server_when_a_body_can_t_be_passed_on() {
    let scratch = Scratch::new("gwbadbody");
    // Waits for the whole request, but on `/early`, answered at its head;
    // counts the connections closed.
    let (listener, port) = bind_free();
    let (heard, ended) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let (hearing, ending) = (heard.clone(), ended.clone());
    let (release, released) = mpsc::channel::<()>();
    let released = Arc::new(Mutex::new(released));
    std::thread::spawn(move || {
        for mut socket in listener.incoming().flatten() {
            let (heard, ended, released) = (hearing.clone(), ending.clone(), released.clone());
            std::thread::spawn(move || {
                let mut got = Vec::new();
                let mut chunk = [0u8; 1024];
                while !got.windows(4).any(|w| w == b"\r\n\r\n") {
                    match socket.read(&mut chunk) {
                        Ok(read @ 1..) => got.extend_from_slice(&chunk[..read]),
                        _ => return,
                    }
                }
                let got = text(&got);
                if !got.starts_with("POST /") {
                    return;
                }
                heard.fetch_add(1, Ordering::SeqCst);
                if got.starts_with("POST /early ") {
                    let _ = socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nte");
                    let _ = released
                        .lock()
                        .unwrap()
                        .recv_timeout(Duration::from_secs(60));
                    let _ = socket.write_all(b"xt");
                }
                while matches!(socket.read(&mut chunk), Ok(read) if read > 0) {}
                ended.fetch_add(1, Ordering::SeqCst);
            });
        }
    });
    let (client, gateway) = serve_local(&scratch);
    let key = key_of(&scratch);
    open_page(&client, gateway, port);
    let post = |path: &str| {
        format!(
            "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{gateway}\r\n\
             Cookie: __gentle_key={key}; __gentle_target_{gateway}={}\r\n\
             Transfer-Encoding: chunked\r\n\r\n",
            signed_target(&key, gateway, "this", port)
        )
    };
    // The client keeps its connection open: only the refusal closes it.
    let endless = format!("5;{}", "x".repeat(9000));
    for (at, bad) in ["zz\r\n", &endless].into_iter().enumerate() {
        let mut socket = connect(gateway);
        socket.write_all(post("/wait").as_bytes()).unwrap();
        wait_for(
            "the request reaching the dev server",
            Duration::from_secs(10),
            || heard.load(Ordering::SeqCst) == at + 1,
        );
        socket.write_all(bad.as_bytes()).unwrap();
        let mut answer = Vec::new();
        socket.read_to_end(&mut answer).unwrap();
        assert_eq!(
            text(&answer),
            refusal(400, "the request's chunked body is malformed")
        );
        wait_for(
            "the dev server's connection closing",
            Duration::from_secs(10),
            || ended.load(Ordering::SeqCst) == at + 1,
        );
    }

    let mut socket = connect(gateway);
    socket.write_all(post("/early").as_bytes()).unwrap();
    let begun = "HTTP/1.1 200 OK\r\nContent-Length: 4\r\nCache-Control: no-store\r\n\
                 Connection: close\r\n\r\nte";
    assert_eq!(read_exactly(&mut socket, begun.len()), begun);
    socket.write_all(b"zz\r\n").unwrap();
    std::thread::sleep(Duration::from_millis(300));
    release.send(()).unwrap();
    let mut rest = Vec::new();
    socket.read_to_end(&mut rest).unwrap();
    assert_eq!(text(&rest), "xt");
}

/// A dev server that waits for the whole of each `POST`, answering at its
/// head an interim 100 to `/continue` and part of its answer to `/early`:
/// its port, and how many of its connections were closed.
fn waiting_for_bodies() -> (u16, Arc<AtomicUsize>) {
    let (listener, port) = bind_free();
    let ended = Arc::new(AtomicUsize::new(0));
    let ending = ended.clone();
    std::thread::spawn(move || {
        for mut socket in listener.incoming().flatten() {
            let ended = ending.clone();
            std::thread::spawn(move || {
                let mut got = Vec::new();
                let mut chunk = [0u8; 1024];
                while !got.windows(4).any(|w| w == b"\r\n\r\n") {
                    match socket.read(&mut chunk) {
                        Ok(read @ 1..) => got.extend_from_slice(&chunk[..read]),
                        _ => return,
                    }
                }
                let got = text(&got);
                if !got.starts_with("POST /") {
                    return;
                }
                if got.starts_with("POST /continue ") {
                    let _ = socket.write_all(b"HTTP/1.1 100 Continue\r\n\r\n");
                } else if got.starts_with("POST /early ") {
                    let _ = socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nte");
                }
                while matches!(socket.read(&mut chunk), Ok(read) if read > 0) {}
                ended.fetch_add(1, Ordering::SeqCst);
            });
        }
    });
    (port, ended)
}

/// A request whose body stops coming, its client still there (60 s; a debug
/// build's server takes another from
/// `GENTLE_SHELL_SERVER_TEST_GATEWAY_BODY_MS`, 1 s here), is over: the dev
/// server's connection closed, the client told so once (408), or, when its
/// answer already began, only closed; nothing behind it read. 128 of them
/// keep no other out.
#[test]
fn the_gateway_lets_go_of_a_body_that_stops_coming() {
    let scratch = Scratch::new("gwstall");
    let (port, ended) = waiting_for_bodies();
    let gateway = free_port();
    let client = serve(
        &scratch,
        free_port(),
        gateway,
        &["--web-local"],
        &[(
            "GENTLE_SHELL_SERVER_TEST_GATEWAY_BODY_MS",
            PathBuf::from("1000"),
        )],
    );
    let key = key_of(&scratch);
    open_page(&client, gateway, port);
    let post = |path: &str, more: &str| {
        let mut socket = connect(gateway);
        write!(
            socket,
            "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{gateway}\r\n\
             Cookie: __gentle_key={key}; __gentle_target_{gateway}={}\r\n{more}",
            signed_target(&key, gateway, "this", port)
        )
        .unwrap();
        socket
    };
    let refused = refusal(
        408,
        "nothing more of the request's body came within 1 second",
    );
    let (length, chunked) = (
        "Content-Length: 10\r\n\r\n",
        "Transfer-Encoding: chunked\r\n\r\n",
    );
    for (at, (path, more, expected)) in [
        ("/wait", format!("{length}hello"), refused.clone()),
        ("/wait", format!("{chunked}5\r\nhel"), refused.clone()),
        ("/wait", format!("{chunked}5\r\nhello\r\n"), refused.clone()),
        ("/wait", length.to_string(), refused.clone()),
        (
            "/continue",
            format!("Expect: 100-continue\r\n{length}"),
            format!("HTTP/1.1 100 Continue\r\n\r\n{refused}"),
        ),
        (
            "/early",
            format!("{length}hello"),
            "HTTP/1.1 200 OK\r\nContent-Length: 4\r\nCache-Control: no-store\r\n\
             Connection: close\r\n\r\nte"
                .to_string(),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let began = Instant::now();
        // Kept open: only the gateway closes it.
        let mut socket = post(path, &more);
        let mut answer = Vec::new();
        let done = socket.read_to_end(&mut answer);
        assert!(done.is_ok(), "{path} {more}: {done:?} {}", text(&answer));
        assert_eq!(text(&answer), expected, "{path} {more}");
        assert!(began.elapsed() >= Duration::from_secs(1), "{path} {more}");
        wait_for(
            "the dev server's connection closing",
            Duration::from_secs(10),
            || ended.load(Ordering::SeqCst) == at + 1,
        );
    }

    let mut stalled: Vec<TcpStream> = (0..128)
        .map(|_| post("/wait", &format!("{length}hello")))
        .collect();
    for socket in &mut stalled {
        let mut answer = Vec::new();
        socket.read_to_end(&mut answer).unwrap();
        assert_eq!(text(&answer), refused);
    }
    // Their clients still there.
    let health = format!("GET /__gentle/health HTTP/1.1\r\nHost: 127.0.0.1:{gateway}\r\n\r\n");
    wait_for("their places being free", Duration::from_secs(10), || {
        text(&raw(gateway, &health)).starts_with("HTTP/1.1 200")
    });
    wait_for(
        "the dev server's connections closing",
        Duration::from_secs(10),
        || ended.load(Ordering::SeqCst) == 6 + 128,
    );
}

/// Only waiting for the client counts as its body having stopped (2 s
/// here): one that keeps coming takes as long as it needs, however slowly;
/// so does one the dev server is slow to take. Nor does it hold for a
/// connection waiting for its next request.
#[test]
fn the_gateway_lets_a_body_that_keeps_coming_take_its_time() {
    let scratch = Scratch::new("gwtrickle");
    let upstream = Upstream::start();
    let gateway = free_port();
    let idle = Duration::from_secs(2);
    let client = serve(
        &scratch,
        free_port(),
        gateway,
        &["--web-local"],
        &[(
            "GENTLE_SHELL_SERVER_TEST_GATEWAY_BODY_MS",
            PathBuf::from("2000"),
        )],
    );
    let key = key_of(&scratch);
    open_page(&client, gateway, upstream.port);
    let post = |port: u16, path: &str, framing: &str| {
        format!(
            "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{gateway}\r\n\
             Cookie: __gentle_key={key}; __gentle_target_{gateway}={}\r\n{framing}\r\n",
            signed_target(&key, gateway, "this", port)
        )
    };
    let kept = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nCache-Control: no-store\r\n\r\nok";

    // One connection, each body slower in all than what stops one.
    let mut socket = connect(gateway);
    for (framing, parts) in [
        ("Content-Length: 10\r\n", vec!["1"; 10]),
        (
            "Transfer-Encoding: chunked\r\n",
            vec!["5", "\r\n", "he", "ll", "o", "\r", "\n", "0\r\n", "\r\n"],
        ),
    ] {
        let began = Instant::now();
        socket
            .write_all(post(upstream.port, "/keepalive", framing).as_bytes())
            .unwrap();
        for part in &parts {
            std::thread::sleep(Duration::from_millis(350));
            socket.write_all(part.as_bytes()).unwrap();
        }
        assert!(began.elapsed() > idle);
        assert_eq!(read_exactly(&mut socket, kept.len()), kept);
        let reached = upstream.next();
        assert!(reached.ends_with(&parts.concat()), "{reached}");
        // Its next request, later than that.
        std::thread::sleep(idle + Duration::from_secs(1));
    }
    open_and_quiet(&mut socket);

    // More than the connections hold, a dev server that reads none of it
    // for longer than that, then all.
    const LENGTH: usize = 64 * 1024 * 1024;
    let (listener, slow) = bind_free();
    std::thread::spawn(move || {
        for mut socket in listener.incoming().flatten() {
            std::thread::spawn(move || {
                let mut got = vec![0u8; 64 * 1024];
                let mut length = 0;
                let mut head = Vec::new();
                while !head.ends_with(b"\r\n\r\n") {
                    if socket.read_exact(&mut got[..1]).is_err() {
                        return;
                    }
                    head.push(got[0]);
                }
                if !head.starts_with(b"POST /slow ") {
                    return;
                }
                std::thread::sleep(idle * 2);
                while length < LENGTH {
                    match socket.read(&mut got) {
                        Ok(read @ 1..) => length += read,
                        _ => return,
                    }
                }
                let _ = socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
            });
        }
    });
    open_page(&client, gateway, slow);
    let mut socket = connect(gateway);
    let began = Instant::now();
    socket
        .write_all(post(slow, "/slow", &format!("Content-Length: {LENGTH}\r\n")).as_bytes())
        .unwrap();
    socket.write_all(&vec![b'x'; LENGTH]).unwrap();
    assert!(began.elapsed() >= idle, "it was all held on the way");
    assert_eq!(read_exactly(&mut socket, kept.len()), kept);
}

/// A page the dev server sends as it renders it comes to the client as it
/// goes, not once whole.
#[test]
fn the_gateway_passes_a_slow_page_on_as_it_comes() {
    let scratch = Scratch::new("gwslow");
    let (client, gateway) = serve_local(&scratch);
    let key = key_of(&scratch);
    // Sends a page's head and first part at once, the rest once released.
    let (listener, slow) = bind_free();
    let (release, released) = mpsc::channel::<()>();
    let released = Arc::new(Mutex::new(released));
    let first = "<html><head><title>s</title></head><body>first";
    let rest = "then the rest</body></html>";
    std::thread::spawn(move || {
        for mut socket in listener.incoming().flatten() {
            let released = released.clone();
            std::thread::spawn(move || {
                let Some((head, _)) = read_request(&mut socket, &mut Vec::new()) else {
                    return;
                };
                if !head.starts_with("GET /slow") {
                    return;
                }
                let _ = socket.write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\
                         Transfer-Encoding: chunked\r\n\r\n{:x}\r\n{first}\r\n",
                        first.len()
                    )
                    .as_bytes(),
                );
                let release = released
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(60));
                if release.is_ok() {
                    let _ = socket
                        .write_all(format!("{:x}\r\n{rest}\r\n0\r\n\r\n", rest.len()).as_bytes());
                }
                let mut chunk = [0u8; 1024];
                while matches!(socket.read(&mut chunk), Ok(read) if read > 0) {}
            });
        }
    });
    let page = |target: &str| {
        format!(
            "GET {target} HTTP/1.1\r\nHost: 127.0.0.1:{gateway}\r\n\
             Cookie: __gentle_key={key}; __gentle_target_{gateway}={}\r\nSec-Fetch-Dest: document\r\n\
             Connection: close\r\n\r\n",
            signed_target(&key, gateway, "this", slow)
        )
    };

    let begun = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nTransfer-Encoding: chunked\r\n\
         Cache-Control: no-store\r\nConnection: close\r\n\r\n{:x}\r\n{first}\r\n",
        first.len()
    );
    open_page(&client, gateway, slow);
    let mut socket = connect(gateway);
    socket.write_all(page("/slow").as_bytes()).unwrap();
    assert_eq!(read_exactly(&mut socket, begun.len()), begun);
    // Only now does the dev server send the rest.
    release.send(()).unwrap();
    let mut more = Vec::new();
    socket.read_to_end(&mut more).unwrap();
    assert_eq!(
        text(&more),
        format!("{:x}\r\n{rest}\r\n0\r\n\r\n", rest.len())
    );
}

/// A key written over the gateway's key file while it serves is taken up
/// once phone access starts again (moved to another port here): the gateway
/// starts again on its own port with the new key, and the old one is
/// refused from then on.
#[test]
fn the_gateway_takes_up_its_key_changed_in_place() {
    let scratch = Scratch::new("gwrekey");
    let upstream = Upstream::start();
    let (phone, gateway) = (free_port(), free_port());
    let client = serve(&scratch, phone, gateway, &["--web-local"], &[]);
    let up = upstream.port;
    let old = key_of(&scratch);
    open_page(&client, gateway, up);
    let new: String = old.chars().rev().collect();
    assert_ne!(new, old);
    std::fs::write(key_file(&scratch), &new).unwrap();
    let get = |key: &str| {
        closed(
            gateway,
            format!(
                "GET /x HTTP/1.1\r\nHost: 127.0.0.1:{gateway}\r\n\
                 Cookie: __gentle_key={key}; __gentle_target_{gateway}={}\r\n\r\n",
                signed_target(key, gateway, "this", up)
            )
            .as_bytes(),
        )
    };
    // Until phone access starts again, the key the gateway started with.
    assert_eq!(get(&old), CLOSED_ANSWER);
    upstream.next();
    assert_eq!(status(&get(&new)), 404);

    let moved = free_port();
    client.send(&json!({"type": "web", "port": moved})).unwrap();
    let web = web_once(&client, Duration::from_secs(20), |web| web.port == moved);
    assert_eq!(
        web.gateway,
        Some(relay::GatewayStatus {
            enabled: true,
            port: gateway,
            on: true,
            error: None,
            ports: gateway_ports(gateway).collect(),
            left_out: Vec::new(),
        })
    );
    assert_eq!(key_of(&scratch), new);
    assert_eq!(status(&get(&old)), 404);
    assert_eq!(get(&new), CLOSED_ANSWER);
    upstream.next();
    upstream.untouched();
}

/// An answer framed both by chunks and by `Content-Length` ends where its
/// chunks do (RFC 9112 §6.3): the gateway passes it on chunked only, its
/// `Content-Length` left out, on a kept connection and a closing one
/// alike, and the request after it on a kept connection gets its own
/// answer whole.
#[test]
fn the_gateway_passes_an_answer_both_chunked_and_by_length_as_chunked_only() {
    let scratch = Scratch::new("gwboth");
    let upstream = Upstream::start();
    let (client, gateway) = serve_local(&scratch);
    let up = upstream.port;
    let key = key_of(&scratch);
    open_page(&client, gateway, up);
    let chosen = signed_target(&key, gateway, "this", up);
    let request = |path: &str, more: &str| {
        format!(
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{gateway}\r\n\
             Cookie: __gentle_key={key}; __gentle_target_{gateway}={chosen}\r\n{more}\r\n"
        )
    };
    let chunked = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nCache-Control: no-store\r\n\r\n5\r\nhello\r\n0\r\n\r\n";
    let kept = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nCache-Control: no-store\r\n\r\nok";
    // What its chunks carry, as a client reads them.
    let carried = |answer: &str| {
        let (head, mut rest) = answer.split_once("\r\n\r\n").unwrap();
        assert!(
            !head.to_ascii_lowercase().contains("content-length"),
            "{head}"
        );
        let mut content = String::new();
        loop {
            let (size, after) = rest.split_once("\r\n").unwrap();
            let size = usize::from_str_radix(size, 16).unwrap();
            if size == 0 {
                assert_eq!(after, "\r\n");
                return content;
            }
            content.push_str(&after[..size]);
            rest = after[size..].strip_prefix("\r\n").unwrap();
        }
    };

    // Kept: one after the other, once each was answered.
    let mut socket = connect(gateway);
    socket
        .write_all(request("/chunked-length", "").as_bytes())
        .unwrap();
    let answer = read_exactly(&mut socket, chunked.len());
    assert_eq!(answer, chunked);
    assert_eq!(carried(&answer), "hello");
    assert!(
        upstream
            .next()
            .starts_with("GET /chunked-length HTTP/1.1\r\n")
    );
    open_and_quiet(&mut socket);
    socket
        .write_all(request("/keepalive", "").as_bytes())
        .unwrap();
    assert_eq!(read_exactly(&mut socket, kept.len()), kept);
    assert!(upstream.next().starts_with("GET /keepalive HTTP/1.1\r\n"));
    open_and_quiet(&mut socket);
    drop(socket);

    // Kept: all at once.
    let mut socket = connect(gateway);
    socket
        .write_all(
            format!(
                "{}{}",
                request("/chunked-length", ""),
                request("/keepalive", "")
            )
            .as_bytes(),
        )
        .unwrap();
    let all = format!("{chunked}{kept}");
    assert_eq!(read_exactly(&mut socket, all.len()), all);
    assert!(
        upstream
            .next()
            .starts_with("GET /chunked-length HTTP/1.1\r\n")
    );
    assert!(upstream.next().starts_with("GET /keepalive HTTP/1.1\r\n"));
    open_and_quiet(&mut socket);
    drop(socket);

    // Closing.
    let answer = closed(
        gateway,
        request("/chunked-length", "Connection: close\r\n").as_bytes(),
    );
    let answer = text(&answer);
    assert_eq!(
        answer,
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n\
         5\r\nhello\r\n0\r\n\r\n"
    );
    assert_eq!(carried(&answer), "hello");
    assert!(
        upstream
            .next()
            .starts_with("GET /chunked-length HTTP/1.1\r\n")
    );
    upstream.untouched();
}

/// Through `tailscale serve` (no `--web-local`), every request on a kept
/// connection is let in anew as the first was: behind the owner's, one
/// with no login, another's, an empty one, or naming another host is
/// refused with 403 and its connection closed, whether it came right
/// behind (pipelined) or once the first was answered; the dev server sees
/// only the owner's.
#[test]
fn the_gateway_admits_every_request_on_a_kept_connection_anew() {
    let scratch = Scratch::new("gwanew");
    let upstream = Upstream::start();
    let (phone, gateway) = (free_port(), free_port());
    let client = serve(&scratch, phone, gateway, &[], &[]);
    let up = upstream.port;
    let key = key_of(&scratch);
    open_page(&client, gateway, up);
    let cookie = format!(
        "Cookie: __gentle_key={key}; __gentle_target_{gateway}={}\r\n",
        signed_target(&key, gateway, "this", up)
    );
    let host = format!("Host: 127.0.0.1:{gateway}\r\n");
    let owner = "Tailscale-User-Login: me@example.com\r\n";
    let good = format!("GET /keepalive HTTP/1.1\r\n{host}{owner}{cookie}\r\n");
    let forwarded =
        format!("GET /keepalive HTTP/1.1\r\nHost: localhost:{up}\r\nConnection: close\r\n\r\n");
    let kept = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nCache-Control: no-store\r\n\r\nok";
    for (bad, why) in [
        (
            format!("GET /x HTTP/1.1\r\n{host}{cookie}\r\n"),
            "phone access answers through tailscale serve, to this machine's owner",
        ),
        (
            format!(
                "GET /x HTTP/1.1\r\n{host}Tailscale-User-Login: you@example.com\r\n{cookie}\r\n"
            ),
            "you@example.com is not this machine's owner in Tailscale",
        ),
        (
            format!("GET /x HTTP/1.1\r\n{host}Tailscale-User-Login: \r\n{cookie}\r\n"),
            " is not this machine's owner in Tailscale",
        ),
        (
            format!("GET /x HTTP/1.1\r\nHost: evil.example\r\n{owner}{cookie}\r\n"),
            "phone access answers only as this machine or its own tailnet name",
        ),
    ] {
        let refused = refusal(403, why);
        // Right behind it, one more behind that, never read either.
        let answer = closed(gateway, format!("{good}{bad}{good}").as_bytes());
        assert_eq!(text(&answer), format!("{kept}{refused}"), "{bad}");
        assert_eq!(upstream.next(), forwarded, "{bad}");
        upstream.untouched();

        // Once the first was answered.
        let mut socket = connect(gateway);
        socket.write_all(good.as_bytes()).unwrap();
        assert_eq!(read_exactly(&mut socket, kept.len()), kept, "{bad}");
        assert_eq!(upstream.next(), forwarded, "{bad}");
        socket.write_all(bad.as_bytes()).unwrap();
        let mut rest = Vec::new();
        socket.read_to_end(&mut rest).unwrap();
        assert_eq!(text(&rest), refused, "{bad}");
        upstream.untouched();
    }
}

/// A dev server that answers a POST before reading its body: the answer
/// is passed on with `Connection: close` and the connection closed, since
/// where the next request would begin isn't known yet; neither the rest of
/// the body nor a request sent behind it reaches a dev server.
#[test]
fn the_gateway_closes_when_answered_before_the_body_came() {
    let scratch = Scratch::new("gwearly");
    let (client, gateway) = serve_local(&scratch);
    let key = key_of(&scratch);
    // Answers as soon as a head came, then keeps everything each of its
    // connections sends.
    let (listener, early) = bind_free();
    let heard = Arc::new(Mutex::new(Vec::<Arc<Mutex<Vec<u8>>>>::new()));
    let hearing = heard.clone();
    std::thread::spawn(move || {
        for mut socket in listener.incoming().flatten() {
            let got = Arc::new(Mutex::new(Vec::new()));
            hearing.lock().unwrap().push(got.clone());
            std::thread::spawn(move || {
                let mut answered = false;
                let mut chunk = [0u8; 4096];
                while let Ok(read @ 1..) = socket.read(&mut chunk) {
                    let mut got = got.lock().unwrap();
                    got.extend_from_slice(&chunk[..read]);
                    if !answered && got.windows(4).any(|w| w == b"\r\n\r\n") {
                        answered = true;
                        let _ = socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
                    }
                }
            });
        }
    });
    let cookie = format!(
        "Cookie: __gentle_key={key}; __gentle_target_{gateway}={}\r\n",
        signed_target(&key, gateway, "this", early)
    );
    let host = format!("Host: 127.0.0.1:{gateway}\r\n");

    open_page(&client, gateway, early);
    let mut socket = connect(gateway);
    socket
        .write_all(
            format!("POST /early HTTP/1.1\r\n{host}{cookie}Content-Length: 10\r\n\r\nhello")
                .as_bytes(),
        )
        .unwrap();
    let answer = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nCache-Control: no-store\r\nConnection: close\r\n\r\nok";
    assert_eq!(read_exactly(&mut socket, answer.len()), answer);
    // The rest of the body, and a request behind it; may find it closed.
    std::thread::sleep(Duration::from_millis(200));
    let _ = socket.write_all(format!("worldGET /behind HTTP/1.1\r\n{host}{cookie}\r\n").as_bytes());
    let mut rest = Vec::new();
    match socket.read_to_end(&mut rest) {
        Ok(_) => assert_eq!(text(&rest), ""),
        // Closed over bytes it never read: closed all the same.
        Err(error) => assert_eq!(
            error.kind(),
            std::io::ErrorKind::ConnectionReset,
            "{}",
            text(&rest)
        ),
    }

    std::thread::sleep(Duration::from_millis(500));
    let heard: Vec<String> = heard
        .lock()
        .unwrap()
        .iter()
        .map(|got| text(&got.lock().unwrap()))
        .collect();
    // Another server's probe may come too; only the POST is the gateway's.
    assert_eq!(
        heard
            .iter()
            .filter(|got| got.starts_with("POST /early "))
            .count(),
        1,
        "{heard:?}"
    );
    for got in &heard {
        assert!(
            !got.contains("world") && !got.contains("/behind"),
            "{heard:?}"
        );
    }
}

/// A stub dev server on a loopback port of its own that answers a request
/// for a path with what `answer` says of it, once, then sends back what
/// comes until its connection is closed: its port, each request's head and
/// body as they came, and how many of its connections were closed.
fn dev_server(
    answer: impl Fn(&str, u16) -> Vec<u8> + Send + Sync + 'static,
) -> (u16, mpsc::Receiver<String>, Arc<AtomicUsize>) {
    let (listener, port) = bind_free();
    let (sent, heads) = mpsc::channel();
    let ended = Arc::new(AtomicUsize::new(0));
    let (answer, ending) = (Arc::new(answer), ended.clone());
    std::thread::spawn(move || {
        for mut socket in listener.incoming().flatten() {
            let (answer, ended, sent) = (answer.clone(), ending.clone(), sent.clone());
            std::thread::spawn(move || {
                let Some((head, body)) = read_request(&mut socket, &mut Vec::new()) else {
                    return;
                };
                let path = head.split(' ').nth(1).unwrap().to_string();
                let _ = sent.send(format!("{head}{body}"));
                let _ = socket.write_all(&answer(&path, port));
                let mut chunk = [0u8; 1024];
                while let Ok(read @ 1..) = socket.read(&mut chunk) {
                    if socket.write_all(&chunk[..read]).is_err() {
                        break;
                    }
                }
                ended.fetch_add(1, Ordering::SeqCst);
            });
        }
    });
    (port, heads, ended)
}

/// Every preview has the same URLs, so a browser that stored one's answers
/// would show them in another: each answer goes out with `Cache-Control:
/// no-store` in place of the dev server's own caching headers, whatever its
/// status, a refused upgrade's too. The rest of its headers stay. Nor is
/// what it stored before asked about again (`If-None-Match`,
/// `If-Modified-Since`, on `GET` and `HEAD`): it may be another preview's.
/// On any other method they say when to write, and reach the dev server.
#[test]
fn the_gateway_lets_no_browser_store_a_preview() {
    let scratch = Scratch::new("gwstore");
    let (port, heads, _) = dev_server(|path, _| {
        match path {
            "/app.js" => {
                "HTTP/1.1 200 OK\r\nCache-Control: public, max-age=3600\r\nETag: \"a\"\r\n\
                 EXPIRES: Thu, 01 Jan 2099 00:00:00 GMT\r\npragma: cache\r\n\
                 cache-control: immutable\r\nContent-Length: 2\r\n\r\nok"
            }
            "/same" => {
                "HTTP/1.1 304 Not Modified\r\nETag: \"a\"\r\nCache-Control: max-age=60\r\n\r\n"
            }
            "/broken" => {
                "HTTP/1.1 500 Internal Server Error\r\nExpires: 0\r\nContent-Length: 2\r\n\r\nno"
            }
            "/ws" => {
                "HTTP/1.1 404 Not Found\r\nCache-Control: max-age=60\r\nContent-Length: 0\r\n\r\n"
            }
            _ => "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok",
        }
        .into()
    });
    let (client, gateway) = serve_local(&scratch);
    let key = key_of(&scratch);
    open_page(&client, gateway, port);
    // The next request for `path`: another program of the machine may send
    // the dev server's port one of its own (`GET /`), which isn't ours.
    let asked = |path: &str| loop {
        let head = heads
            .recv_timeout(Duration::from_secs(10))
            .expect("the request reached the dev server");
        if head.split(' ').nth(1) == Some(path) {
            break head;
        }
    };
    let ask = |method: &str, path: &str, more: &str| {
        let answer = closed(
            gateway,
            format!(
                "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{gateway}\r\n\
                 Cookie: __gentle_key={key}; __gentle_target_{gateway}={}\r\n{more}\r\n",
                signed_target(&key, gateway, "this", port)
            )
            .as_bytes(),
        );
        text(&answer)
    };
    let get = |path: &str, more: &str| ask("GET", path, more);
    let close = "Connection: close\r\n";
    let none = "Cache-Control: no-store\r\nConnection: close\r\n\r\n";
    assert_eq!(
        get("/app.js", close),
        format!("HTTP/1.1 200 OK\r\nETag: \"a\"\r\nContent-Length: 2\r\n{none}ok")
    );
    asked("/app.js");
    assert_eq!(
        get(
            "/same",
            &format!(
                "If-None-Match: \"a\"\r\nif-modified-since: Thu, 01 Jan 2026 00:00:00 GMT\r\n\
                 X-Kept: 1\r\n{close}"
            )
        ),
        format!("HTTP/1.1 304 Not Modified\r\nETag: \"a\"\r\n{none}")
    );
    assert_eq!(
        asked("/same"),
        format!(
            "GET /same HTTP/1.1\r\nHost: localhost:{port}\r\nX-Kept: 1\r\n\
             Connection: close\r\n\r\n"
        )
    );
    let conditions = "If-None-Match: *\r\nIf-Modified-Since: Thu, 01 Jan 2026 00:00:00 GMT\r\n";
    for (method, reached) in [
        ("HEAD", ""),
        ("PUT", conditions),
        ("PATCH", conditions),
        ("DELETE", conditions),
    ] {
        let answer = ask(method, "/own", &format!("{conditions}{close}"));
        assert!(answer.starts_with("HTTP/1.1 200 OK\r\n"), "{answer}");
        assert_eq!(
            asked("/own"),
            format!(
                "{method} /own HTTP/1.1\r\nHost: localhost:{port}\r\n{reached}\
                 Connection: close\r\n\r\n"
            )
        );
    }
    assert_eq!(
        get("/broken", close),
        format!("HTTP/1.1 500 Internal Server Error\r\nContent-Length: 2\r\n{none}no")
    );
    assert_eq!(
        get("/ws", "Upgrade: websocket\r\nConnection: Upgrade\r\n"),
        format!("HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n{none}")
    );
    assert_eq!(
        get("/own", close),
        format!("HTTP/1.1 200 OK\r\nContent-Length: 2\r\n{none}ok")
    );
}

/// A redirect to the dev server itself, as this machine names it, would
/// send the phone to its own loopback: it goes to that path on the gateway,
/// and never to another host by it. One anywhere else is untouched.
#[test]
fn the_gateway_brings_a_dev_server_s_own_redirects_back_to_itself() {
    let scratch = Scratch::new("gwmoved");
    // What the dev server on `{port}` says, and what the phone gets; none:
    // the same.
    let cases = [
        ("http://localhost:{port}/login?a=1#b", Some("/login?a=1#b")),
        ("HTTP://LocalHost:{port}/login", Some("/login")),
        ("http://127.0.0.1:{port}", Some("/")),
        ("http://[::1]:{port}?a=1", Some("/?a=1")),
        // `//evil.example` would be another host's.
        (
            "http://localhost:{port}//evil.example/",
            Some("/.//evil.example/"),
        ),
        (
            "http://localhost:{port}/\\evil.example/",
            Some("/./\\evil.example/"),
        ),
        (
            "http://localhost:{port}/\t/evil.example/",
            Some("/./\t/evil.example/"),
        ),
        ("/login", None),
        ("login", None),
        ("https://example.com/login", None),
        ("http://example.com:{port}/login", None),
        ("http://localhost.example.com:{port}/login", None),
        ("http://localhost:{port}@example.com/login", None),
        ("http://localhost:{port}\\@example.com/login", None),
        ("http://localhost:{port}0/login", None),
        ("http://localhost:1/login", None),
        ("http://localhost/login", None),
        // The same port, however written, and by HTTPS too.
        ("http://localhost:0{port}/login", Some("/login")),
        ("https://localhost:{port}/login", Some("/login")),
        ("https://localhost/login", None),
    ];
    let (port, _heads, _) = dev_server(move |path, port| {
        let at: usize = path[1..].parse().unwrap();
        let location = cases[at].0.replace("{port}", &port.to_string());
        format!("HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\n\r\n")
            .into_bytes()
    });
    let (client, gateway) = serve_local(&scratch);
    let key = key_of(&scratch);
    open_page(&client, gateway, port);
    for (at, (location, expected)) in cases.iter().enumerate() {
        let answer = closed(
            gateway,
            format!(
                "GET /{at} HTTP/1.1\r\nHost: 127.0.0.1:{gateway}\r\n\
                 Cookie: __gentle_key={key}; __gentle_target_{gateway}={}\r\nConnection: close\r\n\r\n",
                signed_target(&key, gateway, "this", port)
            )
            .as_bytes(),
        );
        let answer = text(&answer);
        let said = answer
            .lines()
            .find_map(|line| line.strip_prefix("Location: "))
            .unwrap_or_else(|| panic!("no Location: {answer}"));
        let same = location.replace("{port}", &port.to_string());
        assert_eq!(
            said,
            expected.map_or(same.as_str(), |path| path),
            "{location}"
        );
    }
}

/// The headers a `Connection` names are that connection's alone: neither
/// the dev server nor the phone gets the other's, on an upgrade either,
/// whose own headers go along so it still upgrades, in however many
/// `Connection` fields it asks. Naming `Host` or what frames a body drops
/// neither.
#[test]
fn the_gateway_drops_the_headers_a_connection_names() {
    let scratch = Scratch::new("gwhop");
    let (port, heads, _) = dev_server(|path, _| {
        match path {
            "/ws" => {
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\
                 Connection: Upgrade, X-Hop\r\nX-Hop: up\r\nSec-WebSocket-Accept: s\r\n\r\nhello"
            }
            _ => {
                "HTTP/1.1 200 OK\r\nX-Hop: up\r\nConnection: x-hop, Content-Length\r\n\
                 Connection: X-Other\r\nX-Other: up\r\nX-Kept: 1\r\nContent-Length: 2\r\n\r\nok"
            }
        }
        .into()
    });
    let (client, gateway) = serve_local(&scratch);
    let key = key_of(&scratch);
    open_page(&client, gateway, port);
    let host = format!(
        "Host: 127.0.0.1:{gateway}\r\nCookie: __gentle_key={key}; __gentle_target_{gateway}={}\r\n",
        signed_target(&key, gateway, "this", port)
    );
    let answer = closed(
        gateway,
        format!(
            "POST / HTTP/1.1\r\n{host}Connection: X-Hop, close, Host, Content-Length\r\n\
             x-hop: down\r\nConnection: X-Other\r\nX-Other: down\r\nX-Kept: 1\r\n\
             Content-Length: 5\r\n\r\nhello"
        )
        .as_bytes(),
    );
    assert_eq!(
        text(&answer),
        "HTTP/1.1 200 OK\r\nX-Kept: 1\r\nContent-Length: 2\r\nCache-Control: no-store\r\n\
         Connection: close\r\n\r\nok"
    );
    assert_eq!(
        heads.recv().unwrap(),
        format!(
            "POST / HTTP/1.1\r\nHost: localhost:{port}\r\nX-Kept: 1\r\nContent-Length: 5\r\n\
             Connection: close\r\n\r\nhello"
        )
    );

    for asked in [
        "Connection: X-Hop, Upgrade\r\n",
        "Connection: X-Hop\r\nconnection: Upgrade\r\n",
    ] {
        let mut socket = connect(gateway);
        write!(
            socket,
            "GET /ws HTTP/1.1\r\n{host}Upgrade: websocket\r\n{asked}\
             X-Hop: down\r\nSec-WebSocket-Key: k\r\n\r\n"
        )
        .unwrap();
        let upgraded = "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\
                        Connection: Upgrade, X-Hop\r\nSec-WebSocket-Accept: s\r\n\r\nhello";
        assert_eq!(read_exactly(&mut socket, upgraded.len()), upgraded);
        assert_eq!(
            heads.recv().unwrap(),
            format!(
                "GET /ws HTTP/1.1\r\nHost: localhost:{port}\r\nUpgrade: websocket\r\n\
                 {asked}Sec-WebSocket-Key: k\r\n\r\n"
            )
        );
        socket.write_all(b"both ways").unwrap();
        assert_eq!(read_exactly(&mut socket, 9), "both ways");
    }
}

/// An answer's header that isn't text passes on byte for byte.
#[test]
fn the_gateway_passes_an_answer_s_header_that_is_not_text() {
    let scratch = Scratch::new("gwbytes");
    let (port, _heads, _) = dev_server(|_, _| {
        b"HTTP/1.1 200 OK\r\nX-Label: a\xff\xfe\r\nContent-Length: 2\r\n\r\nok".to_vec()
    });
    let (client, gateway) = serve_local(&scratch);
    let key = key_of(&scratch);
    open_page(&client, gateway, port);
    let answer = closed(
        gateway,
        format!(
            "GET / HTTP/1.1\r\nHost: 127.0.0.1:{gateway}\r\n\
             Cookie: __gentle_key={key}; __gentle_target_{gateway}={}\r\nConnection: close\r\n\r\n",
            signed_target(&key, gateway, "this", port)
        )
        .as_bytes(),
    );
    assert_eq!(
        answer,
        b"HTTP/1.1 200 OK\r\nX-Label: a\xff\xfe\r\nContent-Length: 2\r\n\
          Cache-Control: no-store\r\nConnection: close\r\n\r\nok",
        "{}",
        text(&answer)
    );
}

/// A stream gone quiet (server-sent events, a body cut short) is let go
/// once its client leaves: the dev server's connection is closed and the
/// gateway's slot freed, so 128 of them left behind keep no other out. With
/// its client still there it is never cut, however long past the deadline
/// for an answer to begin.
#[test]
fn the_gateway_lets_go_of_quiet_streams_their_clients_left() {
    let scratch = Scratch::new("gwquiet");
    let events = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n";
    let (port, _heads, ended) = dev_server(move |path, _| {
        match path {
            "/until-closed" => format!("{events}\r\n"),
            "/chunked" => format!("{events}Transfer-Encoding: chunked\r\n\r\n"),
            "/length" => format!("{events}Content-Length: 9\r\n\r\n"),
            other => panic!("{other}"),
        }
        .into_bytes()
    });
    let gateway = free_port();
    let client = serve(
        &scratch,
        free_port(),
        gateway,
        &["--web-local"],
        &[(
            "GENTLE_SHELL_SERVER_TEST_GATEWAY_ANSWER_MS",
            PathBuf::from("2000"),
        )],
    );
    let key = key_of(&scratch);
    open_page(&client, gateway, port);
    let open = |path: &str| {
        let mut socket = connect(gateway);
        write!(
            socket,
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{gateway}\r\n\
             Cookie: __gentle_key={key}; __gentle_target_{gateway}={}\r\n\r\n",
            signed_target(&key, gateway, "this", port)
        )
        .unwrap();
        socket
    };
    let paths = ["/until-closed", "/chunked", "/length"];
    let mut streams: Vec<TcpStream> = (0..128).map(|at| open(paths[at % 3])).collect();
    for socket in &mut streams {
        let head = read_some(socket, "\r\n\r\n");
        assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
    }
    // Quiet past the deadline, their clients there: all still open.
    std::thread::sleep(Duration::from_millis(3500));
    assert_eq!(ended.load(Ordering::SeqCst), 0);
    open_and_quiet(&mut streams[0]);
    drop(streams);
    wait_for(
        "the dev server's connections closing",
        Duration::from_secs(10),
        || ended.load(Ordering::SeqCst) == 128,
    );
    let health = format!("GET /__gentle/health HTTP/1.1\r\nHost: 127.0.0.1:{gateway}\r\n\r\n");
    wait_for("a slot being free", Duration::from_secs(10), || {
        text(&raw(gateway, &health)).starts_with("HTTP/1.1 200")
    });
}

/// Phone access moved off a port it shared with the gateway lets it go
/// before the gateway takes it: previews serve there at once, not on a later
/// try.
#[test]
fn phone_access_moved_off_the_gateway_s_port_lets_previews_serve_at_once() {
    let scratch = Scratch::new("gwoff");
    let (phone, gateway) = (free_port(), free_port());
    let client = serve(&scratch, phone, gateway, &["--web-local"], &[]);
    client
        .send(&json!({"type": "web", "port": gateway}))
        .unwrap();
    web_once(&client, Duration::from_secs(20), |web| web.port == gateway);
    client.send(&json!({"type": "web", "port": phone})).unwrap();
    let web = web_once(&client, Duration::from_secs(20), |web| web.port == phone);
    assert_eq!(web.error, None);
    assert_eq!(
        web.gateway,
        Some(relay::GatewayStatus {
            enabled: true,
            port: gateway,
            on: true,
            error: None,
            ports: gateway_ports(gateway).collect(),
            left_out: Vec::new(),
        })
    );
    let health = format!("GET /__gentle/health HTTP/1.1\r\nHost: 127.0.0.1:{gateway}\r\n\r\n");
    let answer = raw(gateway, &health);
    assert_eq!(status(&answer), 200, "{}", text(&answer));
}

/// The port of a dev server that takes WebSockets, answers `bye` to `end` a
/// second later, and, once its client left, neither closes nor says a thing
/// for a minute, longer than any test waits.
fn deaf_websockets() -> u16 {
    let (listener, port) = bind_free();
    std::thread::spawn(move || {
        for mut socket in listener.incoming().flatten() {
            std::thread::spawn(move || {
                if read_request(&mut socket, &mut Vec::new()).is_none() {
                    return;
                }
                let _ = socket.write_all(
                    b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\
                      Connection: Upgrade\r\n\r\n",
                );
                let mut said = [0u8; 16];
                while let Ok(read @ 1..) = socket.read(&mut said) {
                    if said[..read].ends_with(b"end") {
                        std::thread::sleep(Duration::from_secs(1));
                        let _ = socket.write_all(b"bye");
                    }
                }
                std::thread::sleep(Duration::from_secs(60));
            });
        }
    });
    port
}

/// A WebSocket whose client left, or said it sends no more, is let go of a
/// little later though its dev server never closes it: 128 of them don't
/// hold every place. What the dev server still says meanwhile gets to a
/// client that is there. A quiet one with both sides there is never cut.
#[test]
fn the_gateway_lets_go_of_websockets_their_clients_left() {
    let scratch = Scratch::new("gwwsleft");
    let port = deaf_websockets();
    let (client, gateway) = serve_local(&scratch);
    let key = key_of(&scratch);
    open_page(&client, gateway, port);
    let open = || {
        let mut socket = connect(gateway);
        write!(
            socket,
            "GET /ws HTTP/1.1\r\nHost: 127.0.0.1:{gateway}\r\nCookie: __gentle_key={key}; \
             __gentle_target_{gateway}={}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n",
            signed_target(&key, gateway, "this", port)
        )
        .unwrap();
        let head = read_some(&mut socket, "\r\n\r\n");
        assert!(head.starts_with("HTTP/1.1 101 "), "{head}");
        socket
    };
    let mut quiet = open();
    let mut ending = open();
    let left: Vec<TcpStream> = (0..126).map(|_| open()).collect();
    let since = Instant::now();
    drop(left);
    ending.write_all(b"end").unwrap();
    ending.shutdown(Shutdown::Write).unwrap();
    ending
        .set_read_timeout(Some(Duration::from_secs(12)))
        .unwrap();
    assert_eq!(read_exactly(&mut ending, 3), "bye");
    let closed = ending.read(&mut [0u8; 8]);
    let took = since.elapsed();
    assert!(
        matches!(closed, Ok(0)),
        "not closed after {took:?}: {closed:?}"
    );
    assert!(
        (Duration::from_secs(4)..Duration::from_secs(9)).contains(&took),
        "closed after {took:?}"
    );
    let health = format!("GET /__gentle/health HTTP/1.1\r\nHost: 127.0.0.1:{gateway}\r\n\r\n");
    // Those left free: more at once than the two places still there.
    wait_for("their places being free", Duration::from_secs(5), || {
        let asked: Vec<TcpStream> = (0..100)
            .map(|_| {
                let mut socket = connect(gateway);
                let _ = socket.set_read_timeout(Some(Duration::from_secs(2)));
                let _ = socket.write_all(health.as_bytes());
                socket
            })
            .collect();
        asked.into_iter().all(|mut socket| {
            let mut head = [0u8; 12];
            socket.read_exact(&mut head).is_ok() && &head == b"HTTP/1.1 200"
        })
    });
    // Past that time, and still both ways.
    std::thread::sleep(Duration::from_secs(6));
    quiet.write_all(b"end").unwrap();
    assert_eq!(read_exactly(&mut quiet, 3), "bye");
}

/// Phone access moved onto the gateway's own port serves there at once,
/// not on a later try: the gateway lets the port go first, then says why it
/// doesn't serve, as when both start with the same one.
#[test]
fn phone_access_moved_onto_the_gateway_s_port_serves_at_once() {
    let scratch = Scratch::new("gwonto");
    let (phone, gateway) = (free_port(), free_port());
    let client = serve(&scratch, phone, gateway, &["--web-local"], &[]);
    // Onto one of its other three: that one is left out, and the rest serve,
    // until phone access leaves it.
    for (port, left_out) in [(gateway + 1, vec![gateway + 1]), (phone, vec![])] {
        client.send(&json!({"type": "web", "port": port})).unwrap();
        let web = web_once(&client, Duration::from_secs(20), |web| web.port == port);
        assert_eq!(web.error, None);
        let links = web.gateway.unwrap();
        let left: Vec<u16> = links.left_out.iter().map(|(port, _)| *port).collect();
        assert_eq!((links.on, left), (true, left_out));
    }
    client
        .send(&json!({"type": "web", "port": gateway}))
        .unwrap();
    let web = web_once(&client, Duration::from_secs(20), |web| web.port == gateway);
    assert_eq!(web.error, None);
    assert_eq!(
        web.gateway,
        Some(relay::GatewayStatus {
            enabled: true,
            port: gateway,
            on: false,
            error: Some(format!(
                "port {gateway} is phone access's too: start the server with \
                 --web-gateway=PORT to give links another"
            )),
            ports: Vec::new(),
            left_out: Vec::new(),
        })
    );
    let page = raw(
        gateway,
        &format!(
            "GET /{}/ HTTP/1.1\r\nHost: 127.0.0.1:{gateway}\r\n\r\n",
            web.prefix
        ),
    );
    assert_eq!(status(&page), 200, "{}", text(&page));
}

/// `hosting`'s `web.gateway`, as sent.
fn links_of(connection: &Connection) -> Value {
    loop {
        let message =
            plain::first_message(connection, Duration::from_secs(10)).expect("a hosting came");
        if message["type"] == "hosting" {
            return message["web"]["gateway"].clone();
        }
    }
}

/// Links are shared only once switched on: phone access alone serves no
/// gateway. The switch is kept in `web.json` beside phone access's, without
/// touching it, across a restart; off, nothing listens; on while phone
/// access is off, it says it needs it.
#[test]
fn links_are_shared_only_while_switched_on_and_need_phone_access() {
    let scratch = Scratch::new("gwswitch");
    let (phone, gateway) = (free_port(), free_port());
    let start = |args: &[String]| {
        let started = scratch
            .command("start")
            .args(args)
            .arg("--web-local")
            .output()
            .unwrap();
        assert!(started.status.success(), "{started:?}");
        let client = scratch.client();
        client.send(&relay::make_host(&[])).unwrap();
        (links_of(&client), client)
    };
    let saved = || -> Value {
        let text = std::fs::read_to_string(scratch.0.join("state/web.json")).unwrap();
        serde_json::from_str(&text).unwrap()
    };
    let serves = || TcpStream::connect(("127.0.0.1", gateway)).is_ok();
    let stop = || assert!(scratch.command("stop").output().unwrap().status.success());
    let says = |enabled: bool, port: u16, on: bool, error: Value| {
        let mut said = json!({"enabled": enabled, "port": port, "on": on, "error": error});
        if on {
            said["ports"] = gateway_ports(port).collect();
        }
        said
    };

    // Phone access alone: off, on its default port.
    let (links, client) = start(&[format!("--web={phone}")]);
    assert_eq!(links, says(false, 47474, false, json!(null)));
    assert!(!key_file(&scratch).exists());
    assert_eq!(saved(), json!({"enabled": true, "port": phone}));
    drop(client);
    stop();

    // The option switches it on, on its port, and is kept.
    let (links, client) = start(&[format!("--web-gateway={gateway}")]);
    assert_eq!(links, says(true, gateway, true, json!(null)));
    assert!(serves());
    let on = json!({"enabled": true, "port": phone, "shareLinks": true, "gatewayPort": gateway});
    assert_eq!(saved(), on);

    // A `web` message switches it off, and phone access goes on serving.
    client
        .send(&json!({"type": "web", "shareLinks": false}))
        .unwrap();
    assert_eq!(links_of(&client), says(false, gateway, false, json!(null)));
    assert!(!serves());
    assert!(TcpStream::connect(("127.0.0.1", phone)).is_ok());
    let mut off = on.clone();
    off["shareLinks"] = json!(false);
    assert_eq!(saved(), off);
    // Not a switch: refused, and nothing changes.
    client
        .send(&json!({"type": "web", "shareLinks": "yes"}))
        .unwrap();
    let refused = plain::first_message(&client, Duration::from_secs(10)).unwrap();
    assert_eq!(refused["type"], "error", "{refused}");
    assert_eq!(saved(), off);
    drop(client);
    stop();

    // Off after a restart too; on again, on the port kept.
    let (links, client) = start(&[]);
    assert_eq!(links, says(false, gateway, false, json!(null)));
    assert!(!serves());
    client
        .send(&json!({"type": "web", "shareLinks": true}))
        .unwrap();
    assert_eq!(links_of(&client), says(true, gateway, true, json!(null)));
    assert!(serves());

    // Without phone access it doesn't listen, and says what it needs.
    client.send(&relay::web(Some(false))).unwrap();
    let needs = "sharing links needs phone access, which is off: switch it on too";
    assert_eq!(links_of(&client), says(true, gateway, false, json!(needs)));
    assert!(!serves());
    client.send(&relay::web(Some(true))).unwrap();
    assert_eq!(links_of(&client), says(true, gateway, true, json!(null)));
    assert!(serves());
}

/// What an owner's proxy says of who signed in, besides the header the
/// gateway reads: Cloudflare Access's, Authelia's, oauth2-proxy's.
const PROXYS_OWN: &str = "Cf-Access-Jwt-Assertion: j\r\n\
    cf-access-authenticated-user-email: me@example.com\r\nRemote-User: me\r\n\
    Remote-Email: me@example.com\r\nREMOTE-GROUPS: g\r\nRemote-Name: Me\r\n\
    X-Auth-Request-User: me\r\nX-Auth-Request-Access-Token: t\r\nX-Forwarded-User: me\r\n\
    X-Forwarded-Email: me@example.com\r\nX-Forwarded-Groups: g\r\n\
    X-Forwarded-Preferred-Username: me\r\nX-Forwarded-Access-Token: t\r\n";

/// The cookies those proxies keep who signed in with.
const PROXYS_COOKIES: &str =
    "CF_Authorization=j; _oauth2_proxy=s; _oauth2_proxy_0=s; _oauth2_proxy_csrf=c";

/// Behind the owner's own proxy the gateway lets in exactly whom phone
/// access does: the owner its header names, on every request, with
/// Tailscale never asked and its header worth nothing. The proxy's public
/// host for links is HTTPS whatever the hop to the gateway says, and the
/// page never sees who signed in, nor that proxy's other credentials; its
/// own `Authorization` and cookies reach it. Another owner makes the key, and every
/// cookie signed with it, stop working.
#[test]
fn the_gateway_lets_in_whom_the_owners_proxy_names_and_its_key_goes_with_the_owner() {
    let scratch = Scratch::new("gwproxy");
    let asked = scratch.0.join("asked");
    let tailscale = scratch.0.join("asked-tailscale");
    std::fs::write(
        &tailscale,
        format!("#!/bin/sh\necho \"$@\" >> '{}'\nexit 1\n", asked.display()),
    )
    .unwrap();
    std::fs::set_permissions(&tailscale, std::fs::Permissions::from_mode(0o755)).unwrap();
    let upstream = Upstream::start();
    let up = upstream.port;
    let (phone, gateway) = (free_port(), free_port());
    let client = serve(
        &scratch,
        phone,
        gateway,
        &[
            "--web-identity-header=X-Auth-Email",
            "--web-owner=me@example.com",
            "--web-host=phone.example.com",
            "--web-gateway-host=Links.Example.com",
        ],
        &[("GENTLE_SHELL_TAILSCALE", tailscale.clone())],
    );
    // The hub asks this machine's name once, as it starts; nothing after.
    wait_for("the hub's question", Duration::from_secs(20), || {
        asked.exists()
    });
    std::fs::remove_file(&asked).unwrap();
    let host = "Host: links.example.com\r\n";
    let owner = "X-Auth-Email: ME@example.com\r\n";
    let key = key_of(&scratch);
    // At the proxy's public host for links, with Tailscale never asked.
    let link = || {
        let url = ask_link(&client, up, "/").expect("a link");
        let target = url.strip_prefix("https://links.example.com");
        target.expect(&url).to_string()
    };
    let open = |target: &str, login: &str| {
        raw(
            gateway,
            &format!("GET {target} HTTP/1.1\r\n{host}{login}\r\n"),
        )
    };
    let first = link();
    for refused in [
        "",
        "Tailscale-User-Login: me@example.com\r\n",
        "X-Auth-Email: you@example.com\r\n",
        "X-Auth-Email: me@example.com\r\nX-Auth-Email: me@example.com\r\n",
    ] {
        turned_away(&open(&first, refused), "not-let-in");
    }
    // Who isn't let in doesn't spend it.
    let opened = open(&first, owner);
    assert_eq!(goes_to(&opened), "/");
    assert!(
        text(&opened).contains(&format!(
            "\r\nSet-Cookie: __gentle_key={key}; Path=/; HttpOnly; SameSite=Lax; Secure\r\n"
        )),
        "{}",
        text(&opened)
    );
    let cookie = |key: &str| {
        format!(
            "Cookie: __gentle_key={key}; __gentle_target_{gateway}={}\r\n",
            signed_target(key, gateway, "this", up)
        )
    };
    let page = |key: &str, login: &str| {
        format!(
            "GET /keepalive HTTP/1.1\r\n{host}{login}{}{PROXYS_OWN}\
             X-Forwarded-Proto: http\r\nOrigin: https://links.example.com\r\n\
             Authorization: Bearer page\r\nCookie: session=page; {PROXYS_COOKIES}\r\n\r\n",
            cookie(key)
        )
    };
    // The page isn't told who signed in; the next request on the connection
    // is let in on its own.
    let answer = closed(
        gateway,
        format!("{}{}", page(&key, owner), page(&key, "")).as_bytes(),
    );
    assert_eq!(
        text(&answer),
        format!(
            "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nCache-Control: no-store\r\n\r\nok{}",
            refusal(403, "phone access answers through your proxy, to its owner")
        )
    );
    assert_eq!(
        upstream.next(),
        format!(
            "GET /keepalive HTTP/1.1\r\nHost: localhost:{up}\r\n\
             Origin: http://localhost:{up}\r\nAuthorization: Bearer page\r\n\
             Cookie: session=page\r\nConnection: close\r\n\r\n"
        )
    );
    upstream.untouched();

    // phone-url: where the proxy forwards to, and where links open.
    let url = scratch
        .command("phone-url")
        .env("GENTLE_SHELL_TAILSCALE", &tailscale)
        .output()
        .unwrap();
    assert!(url.status.success(), "{url:?}");
    let printed = text(&url.stdout);
    assert!(
        printed.ends_with(&format!(
            "\nFor links to this machine's pages, forward https://links.example.com/ on your \
             reverse proxy to http://127.0.0.1:{gateway}/ too. They open at \
             https://links.example.com/ through your proxy; `gentle-shell-server link PORT \
             [PATH]` makes one.\n"
        )),
        "{printed}"
    );
    assert!(!asked.exists(), "Tailscale was asked");

    // Phone access's own public host isn't the links'.
    let answer = raw(
        gateway,
        &format!("GET /__gentle/health HTTP/1.1\r\nHost: phone.example.com\r\n{owner}\r\n"),
    );
    assert_eq!(status(&answer), 403, "{}", text(&answer));

    // Another owner: a page still open is cut, and the old key, what it
    // signed and the links made before open nothing, not even for the new
    // owner.
    let before = link();
    let mut socket = connect(gateway);
    socket.write_all(page(&key, owner).as_bytes()).unwrap();
    assert!(read_some(&mut socket, "ok").ends_with("ok"));
    upstream.next();
    let other = json!({"identityHeader": "X-Auth-Email", "owner": "you@example.com",
        "host": "phone.example.com", "gatewayHost": "links.example.com"});
    client
        .send(&json!({"type": "web", "proxy": other}))
        .unwrap();
    assert_eq!(links_of(&client)["on"], true);
    assert!(matches!(socket.read(&mut [0; 16]), Ok(0) | Err(_)));
    let new = key_of(&scratch);
    assert_ne!(new, key);
    let you = "X-Auth-Email: you@example.com\r\n";
    turned_away(&open(&before, you), "code");
    let after = link();
    turned_away(&open(&after, owner), "not-let-in");
    assert_eq!(goes_to(&open(&after, you)), "/");
    assert_eq!(status(&closed(gateway, page(&key, you).as_bytes())), 404);
    upstream.untouched();

    // Back to the first owner: still not the old key.
    let mut back = other.clone();
    back["owner"] = json!("me@example.com");
    client.send(&json!({"type": "web", "proxy": back})).unwrap();
    assert_eq!(links_of(&client)["on"], true);
    assert_eq!(status(&closed(gateway, page(&key, owner).as_bytes())), 404);
    // The same owner served again keeps it.
    let kept = key_of(&scratch);
    client.send(&relay::web(Some(false))).unwrap();
    client.send(&relay::web(Some(true))).unwrap();
    links_of(&client);
    links_of(&client);
    assert_eq!(key_of(&scratch), kept);
}

/// What this machine's own services listen on is never opened as a page,
/// saying which it is: the server's own ports, and the port of the desktop
/// app's device hub, which asks nobody who they are, as recorded when the
/// request comes.
#[test]
fn the_gateway_never_opens_the_ports_of_this_machines_own_services() {
    let scratch = Scratch::new("gwown");
    let upstream = Upstream::start();
    let up = upstream.port;
    let (tailnet, intercom, pairing) = (free_port(), free_port(), free_port());
    let state = scratch.0.join("state");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::set_permissions(&state, std::fs::Permissions::from_mode(0o700)).unwrap();
    for (file, saved) in [
        ("tailnet.json", json!({"enabled": false, "port": tailnet})),
        ("intercom.json", json!({"port": intercom, "machines": []})),
        (
            "host.json",
            json!({"enabled": false, "address": "127.0.0.1", "port": pairing}),
        ),
    ] {
        std::fs::write(state.join(file), saved.to_string()).unwrap();
    }
    let desktop = scratch.0.join("desktop");
    std::fs::create_dir_all(desktop.join("devices")).unwrap();
    let hub = desktop.join("devices/hub.json");
    let (phone, gateway) = (free_port(), free_port());
    let client = serve(
        &scratch,
        phone,
        gateway,
        &["--web-local"],
        &[("GENTLE_SHELL_GPUI_DATA_DIR", desktop.clone())],
    );
    let key = key_of(&scratch);
    let host = format!("Host: 127.0.0.1:{gateway}\r\n");
    let open = |target: &str| raw(gateway, &format!("GET {target} HTTP/1.1\r\n{host}\r\n"));
    let page = |port: u16| {
        closed(
            gateway,
            format!(
                "GET /keepalive HTTP/1.1\r\n{host}Cookie: __gentle_key={key}; __gentle_target_{gateway}={}\r\n\
                 Connection: close\r\n\r\n",
                signed_target(&key, gateway, "this", port)
            )
            .as_bytes(),
        )
    };
    let refused = |port: u16, what: &str| {
        let why = format!("port {port} can't be opened as a page: {what}");
        assert_eq!(ask_link(&client, port, "/"), Err(why.clone()));
        assert_eq!(text(&page(port)), refusal(403, &why));
    };
    refused(phone, "it is phone access's");
    refused(gateway, "it is one of those links open through");
    let on_tailnet = "it is this server's own, for the tailnet";
    refused(tailnet, on_tailnet);
    let between_agents = "it is this server's own, for messages between agents";
    refused(intercom, between_agents);
    let to_pair = "it is this server's own, for devices that pair";
    refused(pairing, to_pair);
    // Changed since: the new one, and the old one is any other.
    client
        .send(&json!({"type": "host", "enabled": false, "address": "127.0.0.1", "port": up}))
        .unwrap();
    wait_for("the new pairing port", Duration::from_secs(10), || {
        status(&page(up)) == 403
    });
    refused(up, to_pair);
    let served = TcpListener::bind(("127.0.0.1", pairing)).unwrap();
    open_page(&client, gateway, pairing);
    drop(served);
    assert_eq!(status(&page(pairing)), 502);
    client
        .send(&json!({"type": "host", "enabled": false, "address": "127.0.0.1", "port": pairing}))
        .unwrap();
    wait_for("the pairing port back", Duration::from_secs(10), || {
        status(&page(up)) == 409
    });
    assert_eq!(goes_to(&open(&link_to(&client, up))), "/");
    assert_eq!(status(&page(up)), 200);
    upstream.next();

    // The hub started on that port since, after the link was made too: it is
    // looked at when it is opened, which spends the link all the same.
    let made = link_to(&client, up);
    std::fs::write(&hub, json!({"port": up, "pid": 1}).to_string()).unwrap();
    assert_eq!(
        turned_away(&open(&made), "devices"),
        format!("port {up} can't be opened as a page: it is the desktop app's device hub's")
    );
    refused(up, "it is the desktop app's device hub's");
    // A record that can't be read could be any port's.
    std::fs::write(&hub, "").unwrap();
    refused(
        up,
        &format!(
            "which port the desktop app's device hub has can't be read in {}",
            hub.display()
        ),
    );
    upstream.untouched();
    // Gone, that port is any other.
    std::fs::remove_file(&hub).unwrap();
    turned_away(&open(&made), "code");
    assert_eq!(status(&page(up)), 200);
    upstream.next();
}

/// Whatever comes of `/__gentle/open`, no page stays at its address, whose
/// code may still be good, in the history every opened page shares: each way
/// it is
/// turned away redirects to a page of the gateway's own, without the code,
/// that says why in fixed words, with the status the failure has. Nothing a
/// link says is shown there, and a reason that isn't one is not found.
#[test]
fn no_answer_to_open_leaves_a_page_at_the_address_with_the_code() {
    let scratch = Scratch::new("gwopen");
    let (client, gateway) = serve_local(&scratch);
    let key = key_of(&scratch);
    let host = format!("Host: 127.0.0.1:{gateway}\r\n");
    // Its server stops once its link is made.
    let (stops, nothing_there) = bind_free();
    let good = link_to(&client, nothing_there);
    drop(stops);
    let secret = good.split_once('=').unwrap().1;
    let get = |target: &str, headers: &str| {
        format!("GET {target} HTTP/1.1\r\n{headers}\r\n").into_bytes()
    };
    let last = if secret.ends_with('0') { '1' } else { '0' };
    let mut not_text = format!("GET {good} HTTP/1.1\r\n{host}X-A: ").into_bytes();
    not_text.extend_from_slice(b"\xff\r\n\r\n");
    let many = "X-A: 1\r\n".repeat(80);
    let long = "a".repeat(20 * 1024);
    let cases: Vec<(Vec<u8>, &str, u16, &str)> = vec![
        (
            get(&good, "Host: evil.example\r\n"),
            "not-let-in",
            403,
            "owner",
        ),
        (
            get(&format!("{}{last}", &good[..good.len() - 1]), &host),
            "code",
            404,
            "opens once",
        ),
        // The code under another name is in the address all the same.
        (
            get(&good.replace("code", "Code"), &host),
            "code",
            404,
            "opens once",
        ),
        // The code is right and the rest can't be read.
        (
            get(&format!("{good}&path=%zz"), &host),
            "request",
            400,
            "can't be read",
        ),
        (
            get(&format!("/__gentle/%6Fpen?code={secret}&path=%"), &host),
            "request",
            400,
            "can't be read",
        ),
        (
            get(&good, &format!("{host}a b\r\n")),
            "request",
            400,
            "can't be read",
        ),
        (not_text, "request", 400, "can't be read"),
        (
            get(&good, &format!("{host}{many}")),
            "too-long",
            431,
            "too long",
        ),
        (
            get(&format!("{good}&path=%2F{long}"), &host),
            "too-long",
            431,
            "too long",
        ),
        (
            format!("POST {good} HTTP/1.1\r\n{host}Content-Length: 2\r\n\r\nhi").into_bytes(),
            "method",
            405,
            "GET",
        ),
        (
            format!("HEAD {good} HTTP/1.1\r\n{host}\r\n").into_bytes(),
            "method",
            405,
            "GET",
        ),
        // The request never ends.
        (
            format!("GET {good} HTTP/1.1\r\n{host}").into_bytes(),
            "late",
            408,
            "too long to",
        ),
    ];
    for (request, code, failure, says) in cases {
        let answer = closed(gateway, &request);
        let what = text(&request[..request.len().min(200)]);
        assert!(!text(&answer).contains(secret), "{what}");
        turned_away(&answer, code);
        let page = closed(gateway, &get(&format!("/__gentle/refused/{code}"), &host));
        assert_eq!(status(&page), failure, "{what}: {}", text(&page));
        assert!(
            text(&page).contains("\r\nContent-Type: text/plain; charset=utf-8\r\n"),
            "{}",
            text(&page)
        );
        assert!(body(&page).contains(says), "{what}: {}", text(&page));
    }
    // Who isn't let in reads why at that address too, as anywhere else.
    let page = closed(
        gateway,
        &get("/__gentle/refused/not-let-in", "Host: evil.example\r\n"),
    );
    assert_eq!(status(&page), 403, "{}", text(&page));
    for none in ["", "nope", "%3Cb%3Ehi", "code/x"] {
        let page = closed(gateway, &get(&format!("/__gentle/refused/{none}"), &host));
        assert_eq!(text(&page), refusal(404, "not found"), "{none}");
    }

    // None of those spent it. Opened, it goes to the page, whose server not
    // answering is said there.
    let opened = closed(gateway, &get(&good, &host));
    assert_eq!(
        text(&opened),
        format!(
            "HTTP/1.1 200 OK\r\nClear-Site-Data: \"storage\"\r\n\
             Content-Type: text/html; charset=utf-8\r\n\
             Set-Cookie: __gentle_target_{gateway}={}; Path=/; HttpOnly; SameSite=Lax\r\n\
             Set-Cookie: __gentle_key={key}; Path=/; HttpOnly; SameSite=Lax\r\n\
             Referrer-Policy: no-referrer\r\nCache-Control: no-store\r\n\
             Content-Length: 60\r\nConnection: close\r\n\r\n\
             <!doctype html><meta http-equiv=\"refresh\" content=\"0;url=/\">",
            signed_target(&key, gateway, "this", nothing_there)
        )
    );
    let cookies = format!(
        "{host}Cookie: __gentle_key={key}; __gentle_target_{gateway}={}\r\n",
        signed_target(&key, gateway, "this", nothing_there)
    );
    let page = closed(gateway, &get("/", &cookies));
    let why = format!("nothing answers on port {nothing_there} of this machine");
    assert_eq!(text(&page), refusal(502, &why));
}

/// While the saved proxy settings can't be used, phone access doesn't serve
/// and neither do shared links, which say why as it does; saved again,
/// valid, both serve.
#[test]
fn shared_links_say_the_saved_proxy_settings_cant_be_used() {
    let scratch = Scratch::new("gwinvalid");
    let (phone, gateway) = (free_port(), free_port());
    let file = scratch.0.join("state/web.json");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    // An identity header without its owner.
    let mut saved = json!({"enabled": true, "port": phone, "identityHeader": "X-Auth-Email",
        "shareLinks": true, "gatewayPort": gateway});
    let why = "the saved proxy settings are invalid: an identity header and an owner go \
               together; save them again or remove web.json";
    for (share, error) in [(false, json!(null)), (true, json!(why))] {
        saved["shareLinks"] = json!(share);
        std::fs::write(&file, saved.to_string()).unwrap();
        assert!(scratch.command("start").output().unwrap().status.success());
        let client = scratch.client();
        client.send(&relay::make_host(&[])).unwrap();
        assert_eq!(
            links_of(&client),
            json!({"enabled": share, "port": gateway, "on": false, "error": error})
        );
        if share {
            client
                .send(&relay::web_proxy(
                    &pi_rpc::remote::proxy::WebProxy::default(),
                ))
                .unwrap();
            let fixed = web_once(&client, Duration::from_secs(20), |web| web.error.is_none());
            let links = fixed.gateway.unwrap();
            assert_eq!((links.on, links.error), (true, None));
        }
        drop(client);
        assert!(scratch.command("stop").output().unwrap().status.success());
    }
}

/// A link opens once, for whoever is let in, on the port and path it was
/// made for, whatever else its address says: opened again it is turned away,
/// but for the browser that already has that same port's cookies, which it
/// takes to its page. It stops working once sharing is switched off.
#[test]
fn a_link_opens_once_and_only_what_it_was_made_for() {
    let scratch = Scratch::new("gwonce");
    let (client, gateway) = serve_local(&scratch);
    let key = key_of(&scratch);
    let ((_page, up), other) = (bind_free(), free_port());
    let host = format!("Host: 127.0.0.1:{gateway}\r\n");
    let get = |target: &str, more: &str| {
        closed(
            gateway,
            format!("GET {target} HTTP/1.1\r\n{host}{more}\r\n").as_bytes(),
        )
    };
    let link = link_on(&client, up, "/docs?a=1#b");
    assert_ne!(link, link_on(&client, up, "/docs?a=1#b"));
    let opened = |answer: &[u8]| {
        let said = text(answer);
        assert_eq!(goes_to(answer), "/docs?a=1#b");
        let chosen = signed_target(&key, gateway, "this", up);
        assert!(
            said.contains(&format!(
                "\r\nSet-Cookie: __gentle_target_{gateway}={chosen}; "
            )),
            "{said}"
        );
    };
    opened(&get(
        &format!("{link}&machine=box&port={other}&path=%2Fother"),
        "",
    ));

    let cookies = |key: &str, port: u16| {
        format!(
            "Cookie: __gentle_key={key}; __gentle_target_{gateway}={}\r\n",
            signed_target(key, gateway, "this", port)
        )
    };
    let wrong: String = key.chars().rev().collect();
    for more in [
        String::new(),
        cookies(&key, other),
        cookies(&wrong, up),
        format!(
            "Cookie: __gentle_target_{gateway}={}\r\n",
            signed_target(&key, gateway, "this", up)
        ),
        format!("Cookie: __gentle_key={key}\r\n"),
    ] {
        assert_eq!(
            turned_away(&get(&link, &more), "code"),
            "not found",
            "{more}"
        );
    }
    opened(&get(&link, &cookies(&key, up)));

    // Two at once: one opens.
    let link = link_on(&client, up, "/docs?a=1#b");
    let opens = std::thread::scope(|scope| {
        let both: Vec<_> = (0..8).map(|_| scope.spawn(|| get(&link, ""))).collect();
        both.into_iter()
            .map(|one| text(&one.join().unwrap()))
            .filter(|said| said.contains("Set-Cookie"))
            .count()
    });
    assert_eq!(opens, 1);

    // Switched off and on again: links made before are gone.
    let link = link_to(&client, up);
    client.send(&relay::share_links(false)).unwrap();
    client.send(&relay::share_links(true)).unwrap();
    assert_eq!(links_of(&client)["on"], false);
    assert_eq!(links_of(&client)["on"], true);
    turned_away(&get(&link, ""), "code");
}

/// A link isn't given once the gateway it was asked of stopped serving while
/// Tailscale said its address, even with another serving since: that one
/// doesn't know it.
#[test]
fn a_link_of_a_gateway_stopped_meanwhile_is_not_given() {
    let scratch = Scratch::new("gwgone");
    let (client, _) = serve_local(&scratch);
    let (_page, up) = bind_free();
    link_to(&client, up);
    let (asked, answer) = (scratch.0.join("asked"), scratch.0.join("answer"));
    let dir = scratch.0.display();
    // Saying what Serve publishes waits until told to.
    std::fs::write(
        scratch.0.join("tailscale"),
        format!(
            "#!/bin/sh\nif [ \"$1\" = serve ]; then : > '{dir}/asked'\n\
             while [ ! -e '{dir}/answer' ]; do sleep 0.05; done; fi\ncat '{dir}'/\"$1\".json\n"
        ),
    )
    .unwrap();
    client
        .send(&relay::page_link("late", None, up, "/", None))
        .unwrap();
    wait_for("asking Tailscale", Duration::from_secs(8), || {
        asked.exists()
    });
    client.send(&relay::share_links(false)).unwrap();
    client.send(&relay::share_links(true)).unwrap();
    assert_eq!(links_of(&client)["on"], false);
    assert_eq!(links_of(&client)["on"], true);
    std::fs::write(&answer, "").unwrap();
    let said = loop {
        let message = plain::first_message(&client, Duration::from_secs(20)).expect("an answer");
        if message["id"] == "late" {
            break message;
        }
    };
    assert_eq!(
        said,
        json!({"type": "error", "id": "late", "message":
            "how links are shared changed while this one was being made: ask for it again"})
    );
    link_to(&client, up);
}

/// `gentle-shell-server link PORT [PATH]` prints a link's address, or says
/// why there is none: sharing is off, nothing publishes it, or its port is
/// never a page's. Neither it, `phone-url`, `status` nor the server's log
/// shows the gateway's key.
#[test]
fn the_link_command_prints_a_link_or_says_why_there_is_none() {
    let scratch = Scratch::new("gwlink");
    let link = |args: &[&str]| scratch.command("link").args(args).output().unwrap();
    let refused = |args: &[&str], why: &str| {
        let output = link(args);
        assert!(!output.status.success(), "{output:?}");
        assert_eq!(text(&output.stdout), "");
        let said = text(&output.stderr);
        assert!(said.contains(why), "{said}");
    };
    refused(&["5173"], "no server runs here");
    let usage = "usage: gentle-shell-server link PORT [PATH] [--machine=ID] [--replace=[ID:]PORT]";
    for bad in [
        &[][..],
        &["x"],
        &["70000"],
        &["5173", "/a", "/b"],
        &["5173", "--replace=x"],
        &["5173", "--replace"],
        &["5173", "--other=1"],
        &["--replace=1"],
        &["5173", "--replace=1", "--replace=2"],
    ] {
        refused(bad, usage);
    }
    // Not text, which a path must be.
    let output = scratch
        .command("link")
        .arg("5173")
        .arg(std::ffi::OsStr::from_bytes(b"/\xff"))
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(text(&output.stdout), "");
    assert_eq!(
        text(&output.stderr),
        format!("gentle-shell-server: {usage}\n")
    );

    let (client, gateway) = serve_local(&scratch);
    let key = key_of(&scratch);
    let (_page, up) = bind_free();
    let up = up.to_string();
    let printed = link(&[&up, "/docs?a=1"]);
    assert!(printed.status.success(), "{printed:?}");
    let url = text(&printed.stdout);
    let target = url
        .strip_prefix(PUBLISHED)
        .and_then(|target| target.strip_suffix('\n'))
        .expect(&url);
    let request = format!("GET {target} HTTP/1.1\r\nHost: 127.0.0.1:{gateway}\r\n\r\n");
    let answer = closed(gateway, request.as_bytes());
    assert_eq!(goes_to(&answer), "/docs?a=1");
    let answer = closed(gateway, request.as_bytes());
    turned_away(&answer, "code");

    refused(
        &[&gateway.to_string()],
        &format!("port {gateway} can't be opened as a page: it is one of those links open through"),
    );
    refused(
        &[&up, "docs"],
        "a link's path must be one on the page's server",
    );
    let nobody = free_port().to_string();
    refused(
        &[&nobody],
        &format!("nothing answers on port {nobody} of this machine"),
    );
    // A foreground `tailscale serve` is in the way only on the gateway's port.
    let serve_json = scratch.0.join("serve.json");
    let mut served: Value = serde_json::from_slice(&std::fs::read(&serve_json).unwrap()).unwrap();
    served["Foreground"] = json!({"abc": {"TCP": {"8443": {"HTTPS": true}}}});
    std::fs::write(&serve_json, served.to_string()).unwrap();
    assert!(link(&[&up]).status.success());
    served["Foreground"] = json!({"abc": {"TCP": {"8444": {"HTTPS": true}}}});
    std::fs::write(&serve_json, served.to_string()).unwrap();
    refused(
        &[&up],
        "a foreground `tailscale serve` (one without --bg, running in some terminal) has HTTPS \
         port 8444, the one they open on. Stop that one",
    );
    std::fs::write(scratch.0.join("serve.json"), "{}").unwrap();
    refused(
        &[&up],
        &format!("tailscale serve --bg --https=8444 http://127.0.0.1:{gateway}"),
    );
    client.send(&relay::share_links(false)).unwrap();
    assert_eq!(links_of(&client)["on"], false);
    refused(&[&up], "links aren't shared from this machine");
    client.send(&relay::share_links(true)).unwrap();
    assert_eq!(links_of(&client)["on"], true);
    client.send(&relay::web(Some(false))).unwrap();
    assert_eq!(links_of(&client)["on"], false);
    refused(&[&up], "sharing links needs phone access, which is off");

    for command in ["phone-url", "status"] {
        let output = scratch
            .command(command)
            .env("GENTLE_SHELL_TAILSCALE", scratch.0.join("tailscale"))
            .output()
            .unwrap();
        assert!(!format!("{output:?}").contains(&key), "{output:?}");
    }
    let log = std::fs::read_to_string(scratch.0.join("state/server.log")).unwrap();
    let code = target.split_once('=').unwrap().1;
    assert!(!log.contains(&key) && !log.contains(code), "{log}");
}

/// What a page's server says for the whole origin, which every page opened
/// later and the gateway itself share, isn't passed on, whatever answer
/// carries it (an interim one and an upgrade's too): the rest is.
#[test]
fn a_page_s_answer_says_nothing_for_the_origin_the_others_share() {
    let scratch = Scratch::new("gwwide");
    let (client, gateway) = serve_local(&scratch);
    let key = key_of(&scratch);
    let dropped = "NEL: {\"report_to\":\"x\",\"max_age\":9}\r\n\
         report-to: {\"group\":\"x\"}\r\nReporting-Endpoints: x=\"https://evil.example\"\r\n\
         Clear-Site-Data: \"*\"\r\nAlt-Svc: h3=\":9\"\r\n\
         Strict-Transport-Security: max-age=9\r\nAccept-CH: Sec-CH-UA-Model\r\n\
         Critical-CH: Sec-CH-UA-Model\r\nSecure-Session-Registration: (ES256);path=\"r\"\r\n\
         Sec-Session-Registration: (ES256);path=\"r\"\r\n\
         Set-Cookie: __gentle_key=; Max-Age=0; Path=/\r\n\
         set-cookie:  __gentle_target =this:1; Path=/\r\n\
         Set-Cookie: =__gentle_key=x; Path=/\r\n\
         Set-Cookie:  =  __gentle_target = this:1 ; Path=/\r\n";
    let kept = "Set-Cookie: =a=__gentle_key\r\n\
         Set-Cookie: a=__gentle_key=1\r\nSet-Cookie: x__gentle_key=1\r\n\
         Content-Security-Policy: default-src 'self'; report-uri /r; report-to x\r\n\
         Service-Worker-Allowed: /\r\n";
    let (listener, up) = bind_free();
    std::thread::spawn(move || {
        for mut socket in listener.incoming().flatten() {
            let Some((head, _)) = read_request(&mut socket, &mut Vec::new()) else {
                continue;
            };
            let last = if head.contains("Upgrade: websocket") {
                "101 Switching Protocols"
            } else {
                "204 No Content"
            };
            let _ = write!(
                socket,
                "HTTP/1.1 103 Early Hints\r\n{dropped}{kept}\r\n\
                 HTTP/1.1 {last}\r\n{dropped}{kept}\r\n"
            );
        }
    });
    open_page(&client, gateway, up);
    let cookies = format!(
        "Cookie: __gentle_key={key}; __gentle_target_{gateway}={}\r\n",
        signed_target(&key, gateway, "this", up)
    );
    for (more, last) in [
        (
            "Connection: close\r\n",
            format!("204 No Content\r\n{kept}Cache-Control: no-store\r\nConnection: close\r\n\r\n"),
        ),
        (
            "Upgrade: websocket\r\nConnection: Upgrade\r\n",
            format!("101 Switching Protocols\r\n{kept}\r\n"),
        ),
    ] {
        let request = format!("GET / HTTP/1.1\r\nHost: 127.0.0.1:{gateway}\r\n{cookies}{more}\r\n");
        assert_eq!(
            text(&closed(gateway, request.as_bytes())),
            format!("HTTP/1.1 103 Early Hints\r\n{kept}\r\nHTTP/1.1 {last}")
        );
    }
}

/// The gateway's own paths are its own however many slashes they are written
/// with: never the page's.
#[test]
fn the_gateway_s_own_paths_with_repeated_slashes_never_reach_the_page() {
    let scratch = Scratch::new("gwslash");
    let upstream = Upstream::start();
    let (client, gateway) = serve_local(&scratch);
    let key = key_of(&scratch);
    open_page(&client, gateway, upstream.port);
    let get = |target: &str| {
        let cookies = format!(
            "Cookie: __gentle_key={key}; __gentle_target_{gateway}={}\r\n",
            signed_target(&key, gateway, "this", upstream.port)
        );
        closed(
            gateway,
            format!("GET {target} HTTP/1.1\r\nHost: 127.0.0.1:{gateway}\r\n{cookies}\r\n")
                .as_bytes(),
        )
    };
    for target in [
        "//__gentle/open?code=c",
        "///__gentle//open?code=c",
        "/%2F__gentle/health",
        "/__gentle//health",
    ] {
        assert_eq!(text(&get(target)), refusal(404, "not found"), "{target}");
    }
    upstream.untouched();
    // Only a page's own that look like them.
    for target in ["//__gentlemen/x", "/a//__gentle/open"] {
        assert_eq!(get(target), CLOSED_ANSWER, "{target}");
        assert!(upstream.next().starts_with(&format!("GET {target} ")));
    }
}

/// Have the stand-in `tailscale serve` publish each of `listeners`, in
/// order, on 8444 and up ([`address`]).
fn publish(scratch: &Scratch, listeners: &[u16]) {
    let mut served = json!({"TCP": {}, "Web": {}});
    for (at, listener) in listeners.iter().enumerate() {
        let https = 8444 + at;
        served["TCP"][https.to_string()] = json!({"HTTPS": true});
        served["Web"][format!("box.tail1234.ts.net:{https}")] =
            json!({"Handlers": {"/": {"Proxy": format!("http://127.0.0.1:{listener}")}}});
    }
    std::fs::write(scratch.0.join("serve.json"), served.to_string()).unwrap();
}

/// Where [`publish`] puts the listener `at` this place.
fn address(at: u16) -> String {
    format!("https://box.tail1234.ts.net:{}", 8444 + at)
}

/// The cookies a browser has once `listener` opened the page on `port`: the
/// key's, and the listener's own, whose signature names all three.
fn cookies_of(key: &str, listener: u16, port: u16) -> String {
    format!(
        "__gentle_key={key}; __gentle_target_{listener}={}",
        signed_target(key, listener, "this", port)
    )
}

/// `GET target` at `listener` with `more` headers: the whole answer.
fn get_at(listener: u16, target: &str, more: &str) -> Vec<u8> {
    let host = format!("Host: 127.0.0.1:{listener}\r\n");
    closed(
        listener,
        format!("GET {target} HTTP/1.1\r\n{host}{more}Connection: close\r\n\r\n").as_bytes(),
    )
}

/// Make a link to the page on `port` and open it at the address it names,
/// of those [`publish`] gave the listeners from `gateway` up: which of them,
/// and its answer.
fn open_link(client: &Connection, gateway: u16, port: u16, more: &str) -> (u16, String) {
    let url = ask_link(client, port, "/").expect("a link");
    let (at, target) = (0..4)
        .find_map(|at| Some((at, url.strip_prefix(&address(at))?)))
        .expect(&url);
    let answer = get_at(gateway + at, target, more);
    assert_eq!(goes_to(&answer), "/");
    (gateway + at, text(&answer))
}

/// What a client that asks for a link to `port` gets, whole, with `more` in
/// what it asks.
fn asked(client: &Connection, port: u16, more: Value) -> Value {
    let mut ask = json!({"type": "page_link", "id": "whole", "port": port});
    ask.as_object_mut()
        .unwrap()
        .extend(more.as_object().unwrap().clone());
    client.send(&ask).unwrap();
    loop {
        let message = plain::first_message(client, Duration::from_secs(20)).expect("an answer");
        if message["id"] == "whole" {
            return message;
        }
    }
}

/// Links open through four listeners: the gateway's port and the next three.
/// One another program holds, or a service of this machine, is left out and
/// said, never published nor given a page, and the others serve; none of the
/// four is a page. `phone-url` gives each a command of its own.
#[test]
fn four_listeners_serve_and_one_taken_is_left_out_and_said() {
    let scratch = Scratch::new("gwfour");
    let gateway = free_port();
    let state = scratch.0.join("state");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::set_permissions(&state, std::fs::Permissions::from_mode(0o700)).unwrap();
    let pairing = gateway + 3;
    let host = json!({"enabled": false, "address": "127.0.0.1", "port": pairing});
    std::fs::write(state.join("host.json"), host.to_string()).unwrap();
    let taken = TcpListener::bind(("127.0.0.1", gateway + 2)).unwrap();
    let client = serve(&scratch, free_port(), gateway, &["--web-local"], &[]);
    for listener in [gateway, gateway + 1] {
        assert_eq!(status(&get_at(listener, "/__gentle/health", "")), 200);
    }
    assert!(TcpStream::connect(("127.0.0.1", pairing)).is_err());
    client.send(&relay::web(None)).unwrap();
    let stands = links_of(&client);
    assert_eq!(
        (&stands["on"], &stands["error"]),
        (&json!(true), &json!(null))
    );
    let left_out = stands["leftOut"].as_array().expect("which are left out");
    let why = |at: usize| left_out[at]["why"].as_str().unwrap().to_string();
    assert_eq!(left_out.len(), 2, "{stands}");
    assert_eq!(left_out[0]["port"], gateway + 2);
    let held = format!("could not listen on 127.0.0.1 port {}: ", gateway + 2);
    assert!(why(0).starts_with(&held), "{stands}");
    assert_eq!(stands["ports"], json!([gateway, gateway + 1]));
    let own = format!("port {pairing} isn't used: it is this server's own, for devices that pair");
    assert_eq!(left_out[1], json!({"port": pairing, "why": own}));

    // None it serves on is a page, nor a service's; one a dev server has is.
    for own in [gateway, gateway + 1] {
        assert_eq!(
            ask_link(&client, own, "/"),
            Err(format!(
                "port {own} can't be opened as a page: it is one of those links open through"
            ))
        );
    }
    assert_eq!(
        ask_link(&client, pairing, "/"),
        Err(format!(
            "port {pairing} can't be opened as a page: it is this server's own, for devices \
             that pair"
        ))
    );
    assert_eq!(open_link(&client, gateway, gateway + 2, "").0, gateway);

    let phone_url = || {
        let url = scratch
            .command("phone-url")
            .env("GENTLE_SHELL_TAILSCALE", scratch.0.join("tailscale"))
            .output()
            .unwrap();
        assert!(url.status.success(), "{url:?}");
        text(&url.stdout)
    };
    let not_used = format!(
        "Not used for links: {}\nNot used for links: {own}\n",
        why(0)
    );
    let command = |https: u16, port: u16| {
        format!("  tailscale serve --bg --https={https} http://127.0.0.1:{port}\n")
    };
    let more = "To keep more than one page open at once, run this too for each more you want, up \
                to 4 in all:\n";
    std::fs::write(scratch.0.join("serve.json"), "{}").unwrap();
    let printed = phone_url();
    assert!(
        printed.ends_with(&format!(
            "\nFor links to this machine's pages (what your projects and agents serve), run this \
             once too:\n{}{more}{}{not_used}",
            command(8444, gateway),
            command(8445, gateway + 1)
        )),
        "{printed}"
    );
    // The second alone published: the first's command takes another port.
    publish(&scratch, &[gateway + 1]);
    let printed = phone_url();
    let open = |urls: &str| {
        format!(
            "\nLinks to this machine's pages open at {urls}. `gentle-shell-server link PORT \
             [PATH]` makes one.\n"
        )
    };
    assert!(
        printed.ends_with(&format!(
            "{}{more}{}{not_used}",
            open(&address(0)),
            command(8445, gateway)
        )),
        "{printed}"
    );
    // One left out is no address, though it is published: its route, on
    // whatever port, is to be turned off; with no command when its port
    // serves something else, which that would turn off too.
    publish(&scratch, &[gateway, gateway + 1, gateway + 2, gateway + 3]);
    let file = scratch.0.join("serve.json");
    let mut served: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    served["Web"]["box.tail1234.ts.net:8447"]["Handlers"]["/phone"] =
        json!({"Proxy": "http://127.0.0.1:1/phone"});
    std::fs::write(&file, served.to_string()).unwrap();
    let printed = phone_url();
    let both = open(&format!("{}, {}", address(0), address(1)));
    let off = |https: u16, how: &str| {
        format!(
            "  Tailscale Serve still sends it what comes to HTTPS port {https}, the cookies that \
             open your pages too: {how}\n"
        )
    };
    let not_used = format!(
        "Not used for links: {}\n{}Not used for links: {own}\n{}",
        why(0),
        off(
            8446,
            "turn that off with `tailscale serve --https=8446 off`"
        ),
        off(
            8447,
            "that port serves other things too, so look at `tailscale serve status` and turn off \
             only its route to /"
        )
    );
    assert!(printed.ends_with(&format!("{both}{not_used}")), "{printed}");
    let [(_one, one), (_two, two), (_three, three)] = [(); 3].map(|()| bind_free());
    assert_eq!(open_link(&client, gateway, one, "").0, gateway + 1);
    let replace = json!({"replace": gateway + 2});
    assert!(asked(&client, two, replace)["url"].is_string());
    let full = asked(&client, three, json!({}));
    assert_eq!(full["pages"].as_array().map(Vec::len), Some(2), "{full}");
    drop(taken);
}

/// Each page has an address of its own, the one it has already before a free
/// one, on every device and across restarts: two open at once. Which is kept
/// owner-only; it goes when who is let in changes, and can't be read, no
/// page has one until its link is made again.
#[test]
fn a_page_keeps_its_address_until_it_cant_be_known() {
    let scratch = Scratch::new("gwkeep");
    let (one, two) = (Upstream::start(), Upstream::start());
    let (client, gateway) = serve_local(&scratch);
    publish(&scratch, &[gateway, gateway + 1]);
    let key = key_of(&scratch);
    assert_eq!(open_link(&client, gateway, one.port, "").0, gateway);
    // Not opened yet, a link holds its address for its page all the same.
    let first = ask_link(&client, two.port, "/").unwrap();
    assert!(first.starts_with(&address(1)), "{first}");
    assert_eq!(open_link(&client, gateway, two.port, "").0, gateway + 1);
    assert_eq!(open_link(&client, gateway, one.port, "").0, gateway);
    let both = || {
        for (listener, page) in [(gateway, &one), (gateway + 1, &two)] {
            let cookies = cookies_of(&key, listener, page.port);
            let answer = get_at(listener, "/", &format!("Cookie: {cookies}\r\n"));
            assert_eq!(answer, CLOSED_ANSWER, "{}", text(&answer));
            page.next();
        }
    };
    both();

    let file = scratch.0.join("state/gateway-pages.json");
    let mode = std::fs::metadata(&file).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    let restart = |client: Connection| {
        drop(client);
        assert!(scratch.command("stop").output().unwrap().status.success());
        let started = scratch
            .command("start")
            .arg("--web-local")
            .env("GENTLE_SHELL_TAILSCALE", scratch.0.join("tailscale"))
            .output()
            .unwrap();
        assert!(started.status.success(), "{started:?}");
        let client = scratch.client();
        client.send(&relay::web(None)).unwrap();
        assert_eq!(links_of(&client)["on"], true);
        client
    };
    let client = restart(client);
    both();
    let kept = ask_link(&client, two.port, "/").unwrap();
    assert!(kept.starts_with(&address(1)), "{kept}");

    // Not read for now: none has a page, why is logged and the file left as
    // it was, whatever is opened meanwhile; read again, they are back.
    // A link to itself can't be read by anyone, root neither.
    let saved = std::fs::read_to_string(&file).unwrap();
    let aside = scratch.0.join("pages");
    std::fs::rename(&file, &aside).unwrap();
    std::os::unix::fs::symlink(&file, &file).unwrap();
    let client = restart(client);
    let cookies = cookies_of(&key, gateway, one.port);
    let answer = get_at(gateway, "/", &format!("Cookie: {cookies}\r\n"));
    assert_eq!(text(&answer), no_preview());
    let log = std::fs::read_to_string(scratch.0.join("state/server.log")).unwrap();
    let why = "preview gateway: could not read which page each address has: Too many levels";
    assert!(log.contains(why), "{log}");
    open_link(&client, gateway, two.port, "");
    assert_eq!(std::fs::read_link(&file).unwrap(), file);
    std::fs::rename(&aside, &file).unwrap();
    let client = restart(client);
    both();

    // Not one that can be read whole: none, never another's.
    let mut client = client;
    for broken in ["", "{}", &saved.replace(&two.port.to_string(), "70000")] {
        std::fs::write(&file, broken).unwrap();
        client = restart(client);
        for (listener, page) in [(gateway, &one), (gateway + 1, &two)] {
            let cookies = cookies_of(&key, listener, page.port);
            let answer = get_at(listener, "/", &format!("Cookie: {cookies}\r\n"));
            assert_eq!(text(&answer), no_preview(), "{broken}");
        }
    }
    one.untouched();
    // The first asked for has the first address now.
    assert_eq!(open_link(&client, gateway, two.port, "").0, gateway);

    // Another owner: nothing of it is left.
    let other = json!({"identityHeader": "X-Auth-Email", "owner": "you@example.com",
        "host": "phone.example.com", "gatewayHost": "a.example.com"});
    client
        .send(&json!({"type": "web", "proxy": other}))
        .unwrap();
    assert_eq!(links_of(&client)["on"], true);
    let left: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(left["pages"], json!({}));
}

/// With one address published a page takes the last one's place; with more,
/// all of them taken, a link isn't made: it says which pages are open and
/// where, in words and as data, and the one named gives its address up, no
/// other, and only once the new one is opened.
#[test]
fn a_page_takes_anothers_address_only_when_told_which() {
    let scratch = Scratch::new("gwreplace");
    let (one, two, three) = (Upstream::start(), Upstream::start(), Upstream::start());
    let (client, gateway) = serve_local(&scratch);
    let key = key_of(&scratch);
    let shows = |listener: u16, page: &Upstream| {
        let cookies = cookies_of(&key, listener, page.port);
        let answer = get_at(listener, "/", &format!("Cookie: {cookies}\r\n"));
        if status(&answer) == 207 {
            page.next();
            return true;
        }
        assert_eq!(text(&answer), no_preview());
        false
    };
    // One published: replaced, once the new one is opened.
    publish(&scratch, &[gateway]);
    open_link(&client, gateway, one.port, "");
    let link = link_to(&client, two.port);
    assert!(shows(gateway, &one));
    assert_eq!(goes_to(&get_at(gateway, &link, "")), "/");
    assert!(shows(gateway, &two) && !shows(gateway, &one));

    publish(&scratch, &[gateway, gateway + 1]);
    assert_eq!(open_link(&client, gateway, one.port, "").0, gateway + 1);
    let pages = json!([
        {"port": two.port, "url": address(0)},
        {"port": one.port, "url": address(1)},
    ]);
    let why = format!(
        "every address links open at has a page:\n  port {} at {}\n  port {} at {}\nSay which one \
         gives its address up: --replace={}, for one",
        two.port,
        address(0),
        one.port,
        address(1),
        two.port
    );
    let refused = json!({"type": "error", "id": "whole", "message": why, "pages": pages});
    assert_eq!(asked(&client, three.port, json!({})), refused);
    let bad = asked(&client, three.port, json!({"replace": 70000}));
    assert_eq!(bad["type"], "error", "{bad}");
    assert!(shows(gateway, &two) && shows(gateway + 1, &one));

    let link = |args: &[&str]| scratch.command("link").args(args).output().unwrap();
    let port = three.port.to_string();
    let output = link(&[&port]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(text(&output.stdout), "");
    assert_eq!(
        text(&output.stderr),
        format!("gentle-shell-server: {why}\n")
    );
    let output = link(&[&port, &format!("--replace={}", one.port)]);
    assert!(output.status.success(), "{output:?}");
    let url = text(&output.stdout);
    let target = url.trim_end().strip_prefix(&address(1)).expect(&url);
    // Until it is opened, that page stays, and the address is given to no
    // third one.
    assert!(shows(gateway + 1, &one));
    let held = asked(&client, one.port, json!({}));
    assert_eq!(held["pages"][1]["port"], three.port, "{held}");
    assert_eq!(goes_to(&get_at(gateway + 1, target, "")), "/");
    assert!(shows(gateway + 1, &three));
    assert!(!shows(gateway + 1, &one) && shows(gateway, &two));

    // Told to give up an address whose link wasn't opened yet: that link
    // opens nothing any more.
    let of = |page: &Upstream, replace: &Upstream| {
        let said = asked(&client, page.port, json!({"replace": replace.port}));
        let url = said["url"].as_str().unwrap_or_else(|| panic!("{said}"));
        url.strip_prefix(&address(1)).expect(url).to_string()
    };
    let given_up = of(&one, &three);
    let last = of(&three, &one);
    turned_away(&get_at(gateway + 1, &given_up, ""), "code");
    assert_eq!(goes_to(&get_at(gateway + 1, &last, "")), "/");
    assert!(shows(gateway + 1, &three));
}

/// The page named to give its address up does, with another free too; when
/// none of them is on that port, or the page asked for has an address
/// already, there is no link, and it is said.
#[test]
fn a_page_named_to_give_its_address_up_is_never_passed_over() {
    let scratch = Scratch::new("gwnamed");
    let (client, gateway) = serve_local(&scratch);
    let [(_one, one), (_two, two), (_three, three)] = [(); 3].map(|()| bind_free());
    let nobody = free_port();
    let replacing = |port: u16, replace: u16| {
        let mut said = asked(&client, port, json!({"replace": replace}));
        said["url"].take().as_str().map_or_else(
            || {
                assert_eq!(said["pages"], Value::Null, "{said}");
                Err(said["message"].as_str().unwrap().to_string())
            },
            |url| Ok(url.to_string()),
        )
    };
    let none = |port: u16| {
        Err(format!(
            "no address links open at has a page on port {port} to replace: leave --replace out"
        ))
    };
    publish(&scratch, &[gateway, gateway + 1]);
    // None has one yet.
    assert_eq!(replacing(one, nobody), none(nobody));
    open_link(&client, gateway, one, "");
    assert_eq!(replacing(two, nobody), none(nobody));
    let url = replacing(two, one).unwrap();
    let target = url.strip_prefix(&address(0)).expect(&url);
    assert_eq!(goes_to(&get_at(gateway, target, "")), "/");
    // The other one stayed free.
    assert_eq!(open_link(&client, gateway, one, "").0, gateway + 1);

    let has = Err(format!(
        "the page on port {one} has an address already, {}: leave --replace out",
        address(1)
    ));
    assert_eq!(replacing(one, two), has);
    assert_eq!(replacing(one, one), has);
    assert_eq!(replacing(one, nobody), has);
    let output = scratch
        .command("link")
        .args([three.to_string(), format!("--replace={nobody}")])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(text(&output.stdout), "");
    assert_eq!(
        text(&output.stderr),
        format!("gentle-shell-server: {}\n", none(nobody).unwrap_err())
    );

    // With only one published, too.
    publish(&scratch, &[gateway]);
    assert_eq!(replacing(three, one), none(one));
    let url = replacing(three, two).unwrap();
    assert!(url.starts_with(&address(0)), "{url}");
}

/// A link opens only at its own address, and a page's cookie only there:
/// neither its value under another listener's name nor another's cookie
/// reaches a page. The gateway's cookies of every listener stay its own,
/// both ways.
#[test]
fn a_page_s_cookie_and_link_are_good_only_at_its_own_address() {
    let scratch = Scratch::new("gwbound");
    let (one, two) = (Upstream::start(), Upstream::start());
    let (client, gateway) = serve_local(&scratch);
    publish(&scratch, &[gateway, gateway + 1]);
    let key = key_of(&scratch);
    let next = gateway + 1;
    open_link(&client, gateway, one.port, "");
    let url = ask_link(&client, two.port, "/").unwrap();
    let target = url.strip_prefix(&address(1)).expect(&url);
    // Tried at the other address, it isn't spent.
    turned_away(&get_at(gateway, target, ""), "code");
    let opened = text(&get_at(next, target, ""));
    let cookie = signed_target(&key, next, "this", two.port);
    assert!(
        opened.contains(&format!(
            "\r\nSet-Cookie: __gentle_target_{next}={cookie}; Path=/; HttpOnly; SameSite=Lax\r\n"
        )),
        "{opened}"
    );

    let other = signed_target(&key, gateway, "this", one.port);
    for (listener, cookies) in [
        // The other's value, under this one's name.
        (gateway, format!("__gentle_target_{gateway}={cookie}")),
        (next, format!("__gentle_target_{next}={other}")),
        // Only the other's cookie.
        (gateway, format!("__gentle_target_{next}={cookie}")),
        // Signed, but not the page this address has.
        (
            gateway,
            format!(
                "__gentle_target_{gateway}={}",
                signed_target(&key, gateway, "this", two.port)
            ),
        ),
    ] {
        let headers = format!("Cookie: __gentle_key={key}; {cookies}\r\n");
        assert_eq!(
            text(&get_at(listener, "/", &headers)),
            no_preview(),
            "{cookies}"
        );
    }
    one.untouched();

    // The browser sends the cookies of all: the page sees none of them.
    let all = format!(
        "Cookie: a=1; {}; {}; __gentle_target_1=x\r\n",
        cookies_of(&key, gateway, one.port),
        cookies_of(&key, next, two.port)
    );
    for (listener, page) in [(gateway, &one), (next, &two)] {
        assert_eq!(get_at(listener, "/", &all), CLOSED_ANSWER);
        let asked = page.next();
        assert!(asked.contains("\r\nCookie: a=1\r\n"), "{asked}");
        assert!(!asked.contains("__gentle"), "{asked}");
    }
    // Nor does a page set one.
    let set = "Set-Cookie: a=1\r\n";
    let (setting, _, _) = dev_server(move |_, _| {
        format!(
            "HTTP/1.1 200 OK\r\nSet-Cookie: __gentle_target_{next}=x\r\n{set}\
             Set-Cookie: =__gentle_target_{gateway}=x\r\nContent-Length: 0\r\n\r\n"
        )
        .into_bytes()
    });
    publish(&scratch, &[gateway]);
    open_link(&client, gateway, setting, "");
    let cookies = format!("Cookie: {}\r\n", cookies_of(&key, gateway, setting));
    assert_eq!(
        text(&get_at(gateway, "/", &cookies)),
        format!(
            "HTTP/1.1 200 OK\r\n{set}Content-Length: 0\r\nCache-Control: no-store\r\n\
             Connection: close\r\n\r\n"
        )
    );
}

/// A page at another address of the same host is the same site to the
/// browser, which sends the cookies along: what it asks for here is refused,
/// but for opening a page whole. A browser that doesn't say goes on.
#[test]
fn a_page_at_another_address_asks_nothing_of_this_one() {
    let scratch = Scratch::new("gwsite");
    let page = Upstream::start();
    let (client, gateway) = serve_local(&scratch);
    open_link(&client, gateway, page.port, "");
    let cookies = cookies_of(&key_of(&scratch), gateway, page.port);
    let get = |site: &str, mode: &str, dest: &str| {
        let said = [
            ("Sec-Fetch-Site", site),
            ("Sec-Fetch-Mode", mode),
            ("Sec-Fetch-Dest", dest),
        ]
        .iter()
        .filter(|(_, value)| !value.is_empty())
        .map(|(name, value)| format!("{name}: {value}\r\n"))
        .collect::<String>();
        get_at(gateway, "/", &format!("Cookie: {cookies}\r\n{said}"))
    };
    for site in ["same-site", "cross-site"] {
        for (mode, dest) in [
            ("no-cors", "image"),
            ("no-cors", "empty"),
            ("cors", "empty"),
            ("navigate", "iframe"),
            ("navigate", ""),
            ("websocket", "websocket"),
            ("", "document"),
            ("", ""),
        ] {
            assert_eq!(
                text(&get(site, mode, dest)),
                refusal(403, "the gateway answers only its own pages"),
                "{site} {mode} {dest}"
            );
        }
    }
    page.untouched();
    for (site, mode, dest) in [
        ("same-site", "navigate", "document"),
        ("cross-site", "navigate", "document"),
        ("same-origin", "cors", "empty"),
        ("same-origin", "navigate", "iframe"),
        ("none", "navigate", "document"),
        ("", "", ""),
    ] {
        assert_eq!(get(site, mode, dest), CLOSED_ANSWER, "{site} {mode} {dest}");
        page.next();
    }

    // Nor does it load a whole page before anyone opens it: a link it has
    // isn't spent so.
    let ahead = |target: &str, site: &str, purpose: &str| {
        let said = format!(
            "Sec-Fetch-Site: {site}\r\nSec-Fetch-Mode: navigate\r\nSec-Fetch-Dest: document\r\n\
             Sec-Purpose: {purpose}\r\n"
        );
        get_at(gateway, target, &format!("Cookie: {cookies}\r\n{said}"))
    };
    let link = link_to(&client, page.port);
    // Chromium says `none` of another address's.
    for site in ["same-site", "cross-site", "none"] {
        for purpose in ["prefetch", "prefetch;prerender"] {
            assert_eq!(
                text(&ahead("/", site, purpose)),
                refusal(403, "the gateway answers only its own pages"),
                "{site} {purpose}"
            );
            assert_eq!(
                turned_away(&ahead(&link, site, purpose), "elsewhere"),
                "the gateway answers only its own pages"
            );
        }
    }
    // Nor opens a link anywhere but as a whole page: not in a frame.
    for site in ["same-site", "cross-site"] {
        for (mode, dest) in [
            ("navigate", "iframe"),
            ("no-cors", "image"),
            ("cors", "empty"),
        ] {
            let said = format!(
                "Sec-Fetch-Site: {site}\r\nSec-Fetch-Mode: {mode}\r\nSec-Fetch-Dest: {dest}\r\n"
            );
            turned_away(&get_at(gateway, &link, &said), "elsewhere");
        }
    }
    page.untouched();
    assert_eq!(ahead("/", "same-origin", "prefetch"), CLOSED_ANSWER);
    page.next();
    // Unspent: it opens, followed from another site, without the cookies that
    // would open it anyway.
    let followed =
        "Sec-Fetch-Site: cross-site\r\nSec-Fetch-Mode: navigate\r\nSec-Fetch-Dest: document\r\n";
    assert_eq!(goes_to(&get_at(gateway, &link, followed)), "/");
}

/// What the last page left in the browser at an address is cleared when
/// another opens there, in each browser that had the last one, and never when
/// the same page opens again.
#[test]
fn what_the_last_page_stored_is_cleared_when_another_takes_its_address() {
    let scratch = Scratch::new("gwclear");
    let (client, gateway) = serve_local(&scratch);
    let key = key_of(&scratch);
    let ((_one, one), (_two, two)) = (bind_free(), bind_free());
    let clears = |port: u16, had: Option<u16>| {
        let had = had.map_or(String::new(), |had| {
            format!("Cookie: {}\r\n", cookies_of(&key, gateway, had))
        });
        let (_, answer) = open_link(&client, gateway, port, &had);
        // Never on a redirect, where WebKit passes it over.
        let clearing = answer.starts_with("HTTP/1.1 200 ");
        assert_eq!(clearing, answer.contains("Clear-Site-Data"), "{answer}");
        clearing
    };
    assert!(clears(one, None));
    assert!(!clears(one, Some(one)));
    // Its cookies may be gone, and what the last page stored not.
    assert!(clears(one, None));
    assert!(clears(two, Some(one)));
    assert!(!clears(two, Some(two)));
    // Another browser, which had the first one.
    assert!(clears(two, Some(one)));

    // Whatever the path has is only the address that page goes on to; the
    // link opened again goes there with a redirect, nothing to clear.
    let path = "/ñ<b>&amp;?a=\"'&b=1;url=/x#é";
    let link = link_on(&client, one, path);
    assert_eq!(
        goes_to(&get_at(gateway, &link, "")),
        "/ñ&lt;b&gt;&amp;amp;?a=&quot;'&amp;b=1;url=/x#é"
    );
    let had = format!("Cookie: {}\r\n", cookies_of(&key, gateway, one));
    let again = get_at(gateway, &link, &had);
    assert_eq!((status(&again), goes_to(&again)), (303, path.to_string()));
}

/// A host name stays its own listener's when one before it is left out.
#[test]
fn a_host_name_keeps_its_listener_with_a_middle_one_left_out() {
    let scratch = Scratch::new("gwmiddle");
    let gateway = free_port();
    let _taken = TcpListener::bind(("127.0.0.1", gateway + 1)).unwrap();
    let client = serve(
        &scratch,
        free_port(),
        gateway,
        &[
            "--web-identity-header=X-Auth-Email",
            "--web-owner=me@example.com",
            "--web-host=phone.example.com",
            "--web-gateway-host=a.example.com,b.example.com,c.example.com",
        ],
        &[],
    );
    let pages = [(); 3].map(|()| bind_free());
    for (at, name, page) in [(0, "a", &pages[0]), (2, "c", &pages[1])] {
        let url = ask_link(&client, page.1, "/").expect("a link");
        let target = url
            .strip_prefix(&format!("https://{name}.example.com"))
            .expect(&url);
        let request = format!(
            "GET {target} HTTP/1.1\r\nHost: {name}.example.com\r\n\
             X-Auth-Email: me@example.com\r\n\r\n"
        );
        assert_eq!(goes_to(&closed(gateway + at, request.as_bytes())), "/");
    }
    let refused = asked(&client, pages[2].1, json!({}));
    let urls: Vec<_> = refused["pages"].as_array().unwrap().iter().collect();
    assert_eq!(urls.len(), 2, "{refused}");
    let url = scratch.command("phone-url").output().unwrap();
    let printed = text(&url.stdout);
    assert!(
        printed.contains(&format!(
            "https://c.example.com/ to http://127.0.0.1:{}/ too. They open at \
             https://a.example.com/, https://c.example.com/ through",
            gateway + 2
        )),
        "{printed}"
    );
}

/// Behind the owner's own proxy each address is a host name, in the order of
/// the listeners, let in only at its own.
#[test]
fn each_address_has_a_host_name_of_its_own_behind_the_owners_proxy() {
    let scratch = Scratch::new("gwhosts");
    let gateway = free_port();
    let client = serve(
        &scratch,
        free_port(),
        gateway,
        &[
            "--web-identity-header=X-Auth-Email",
            "--web-owner=me@example.com",
            "--web-host=phone.example.com",
            "--web-gateway-host=A.example.com,b.example.com",
        ],
        &[],
    );
    let [(_one, one), (_two, two), (_three, three)] = [(); 3].map(|()| bind_free());
    for (at, name, port) in [(0, "a", one), (1, "b", two)] {
        let host = format!("https://{name}.example.com");
        let url = ask_link(&client, port, "/").expect("a link");
        let target = url.strip_prefix(&host).expect(&url);
        let get = |target: &str, name: &str| {
            closed(
                gateway + at,
                format!(
                    "GET {target} HTTP/1.1\r\nHost: {name}.example.com\r\n\
                     X-Auth-Email: me@example.com\r\n\r\n"
                )
                .as_bytes(),
            )
        };
        let other = if at == 0 { "b" } else { "a" };
        assert_eq!(status(&get("/__gentle/health", other)), 403);
        let opened = get(target, name);
        assert_eq!(goes_to(&opened), "/");
        assert!(text(&opened).contains("; Secure\r\n"), "{}", text(&opened));
    }
    let full = asked(&client, three, json!({}));
    assert_eq!(full["pages"].as_array().map(Vec::len), Some(2), "{full}");
    let url = scratch.command("phone-url").output().unwrap();
    let printed = text(&url.stdout);
    assert!(
        printed.ends_with(&format!(
            "\nFor links to this machine's pages, forward https://a.example.com/ on your reverse \
             proxy to http://127.0.0.1:{gateway}/ and https://b.example.com/ to \
             http://127.0.0.1:{}/ too. They open at https://a.example.com/, \
             https://b.example.com/ through your proxy; `gentle-shell-server link PORT [PATH]` \
             makes one.\n",
            gateway + 1
        )),
        "{printed}"
    );
}

/// A page's path and query reach its server byte for byte, also what doesn't
/// decode; the gateway's own paths, however they are encoded, never do, and
/// must decode, as phone access's.
#[test]
fn a_page_s_address_goes_on_as_it_came() {
    let scratch = Scratch::new("gwraw");
    let upstream = Upstream::start();
    let (phone, gateway) = (free_port(), free_port());
    let client = serve(&scratch, phone, gateway, &["--web-local"], &[]);
    let key = key_of(&scratch);
    open_page(&client, gateway, upstream.port);
    let cookies = format!("Cookie: {}\r\n", cookies_of(&key, gateway, upstream.port));
    for target in [
        "/?q=50%",
        "/?q=50%&r=%zz&s=%ff+a%20b",
        "/100%/a%zz/%FF%fe?%",
        "/a%2Fb/../c%2e%2E/./d;x?a[]=<\"'|\\^`{}>#h",
        "/caf\u{e9}?q=\u{f1}",
        "/%255F_gentle/health%",
    ] {
        let answer = get_at(gateway, target, &cookies);
        assert_eq!(answer, CLOSED_ANSWER, "{target}: {}", text(&answer));
        let sent = upstream.next();
        assert!(
            sent.starts_with(&format!("GET {target} HTTP/1.1\r\n")),
            "{target}: {sent}"
        );
    }
    // Its own, however written: 400 when it doesn't decode, else as ever.
    for (target, failure) in [
        ("/__gentle/%", 400),
        ("/__gentle/health?q=50%", 400),
        ("/%5f%5Fgentle%2Fhealth%zz", 400),
        ("/%5F_gentl%65/%ff", 400),
        ("/__gentle/health%00", 404),
        ("//__gentle/%zz", 404),
        ("/%2f%5f_gentle%2F%ff?%", 404),
        ("/%5f%5Fgentle%2Fhealth", 200),
    ] {
        let answer = get_at(gateway, target, &cookies);
        assert_eq!(status(&answer), failure, "{target}: {}", text(&answer));
    }
    // Every check goes first, whatever the address.
    let origin = "Origin: https://other.example\r\n";
    let worker = "Service-Worker: script\r\n";
    for (more, failure) in [
        (String::new(), 404),
        (format!("{cookies}{origin}"), 403),
        (format!("{cookies}{worker}"), 403),
    ] {
        let answer = get_at(gateway, "/a%zz?q=50%", &more);
        assert_eq!(status(&answer), failure, "{more}: {}", text(&answer));
    }
    upstream.untouched();
    client.send(&relay::web(None)).unwrap();
    let prefix = web_of(&client).prefix;
    for target in ["/?q=50%", "/%zz", "/api/theme?machine=%ff"] {
        let answer = get_at(phone, &format!("/{prefix}{target}"), "");
        assert_eq!(status(&answer), 400, "{target}: {}", text(&answer));
    }
}

/// What a client that isn't let in sends can't write lines of its own in the
/// server's log, nor what a terminal obeys, nor fill it: neither its path nor
/// the login it gives, in phone access and in the gateway.
#[test]
fn what_a_client_sends_is_logged_on_one_line_and_cut() {
    let scratch = Scratch::new("gwlog");
    let (phone, gateway) = (free_port(), free_port());
    let client = serve(&scratch, phone, gateway, &[], &[]);
    client.send(&relay::web(None)).unwrap();
    let prefix = web_of(&client).prefix;
    let long = "a".repeat(8000);
    for (port, base) in [(gateway, String::new()), (phone, format!("/{prefix}"))] {
        for (path, login) in [
            ("/%0Aforged%1b[31m%C2%9b%E2%80%A8", "you@example.com"),
            ("/x", "you\u{9b}31m\tforged\u{2028}"),
            (&*format!("/{long}"), "you@example.com"),
            ("/x", &long),
        ] {
            let login = format!("Tailscale-User-Login: {login}\r\n");
            let answer = get_at(port, &format!("{base}{path}"), &login);
            assert_eq!(status(&answer), 403, "{}", text(&answer));
        }
        let method = format!("{long} {base}/x HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n");
        assert_eq!(status(&closed(port, method.as_bytes())), 403);
    }
    let log = std::fs::read_to_string(scratch.0.join("state/server.log")).unwrap();
    let refused: Vec<&str> = log
        .split('\n')
        .filter(|line| line.contains(": refused "))
        .collect();
    assert_eq!(refused.len(), 10, "{log}");
    for own in ["preview gateway", "phone access"] {
        let first = format!(
            "{own}: refused GET /\\nforged\\u{{1b}}[31m\\u{{9b}}\\u{{2028}}: you@example.com is \
             not this machine's owner in Tailscale"
        );
        assert!(refused.contains(&first.as_str()), "{log}");
        let second = format!(
            "{own}: refused GET /x: you\\u{{9b}}31m\\tforged\\u{{2028}} is not this machine's \
             owner in Tailscale"
        );
        assert!(refused.contains(&second.as_str()), "{log}");
    }
    assert!(log.lines().all(|line| line.len() < 1000), "{log}");
    assert!(!log.contains("\nforged"), "{log}");
}

/// Phone access's secret prefix.
fn prefix_of(client: &Connection) -> String {
    client.send(&relay::web(None)).unwrap();
    web_of(client).prefix
}

/// What phone access on `phone` answers to `asked` (`GET /api/pages`), under
/// `prefix`, with `more` headers and `sent` as its body.
fn phone_says(phone: u16, prefix: &str, asked: &str, more: &str, sent: &str) -> Vec<u8> {
    let (method, path) = asked.split_once(' ').unwrap();
    let request = format!(
        "{method} /{prefix}{path} HTTP/1.1\r\nHost: 127.0.0.1:{phone}\r\n{more}\
         Content-Length: {}\r\n\r\n{sent}",
        sent.len()
    );
    closed(phone, request.as_bytes())
}

/// The headers the owner's phone sends, through `tailscale serve`.
const AS_OWNER: &str = "Tailscale-User-Login: me@example.com\r\nContent-Type: application/json\r\n";

/// What the owner's phone gets for `sent` to `POST /api/page-link`: never to
/// be stored.
fn phone_link(phone: u16, prefix: &str, sent: &Value) -> Value {
    let asked = "POST /api/page-link";
    let answer = phone_says(phone, prefix, asked, AS_OWNER, &sent.to_string());
    let said = text(&answer);
    assert_eq!(status(&answer), 200, "{said}");
    assert!(said.contains("\r\nCache-Control: no-store\r\n"), "{said}");
    serde_json::from_str(&body(&answer)).unwrap()
}

/// What the owner's phone gets for `GET /api/pages`: never to be stored.
fn phone_pages(phone: u16, prefix: &str) -> Value {
    let answer = phone_says(phone, prefix, "GET /api/pages", AS_OWNER, "");
    let said = text(&answer);
    assert_eq!(status(&answer), 200, "{said}");
    assert!(said.contains("\r\nCache-Control: no-store\r\n"), "{said}");
    serde_json::from_str(&body(&answer)).unwrap()
}

/// The routes of phone access to the pages are let in to as any other of its
/// API: nobody else learns of a page nor gets a link.
#[test]
fn only_who_phone_access_lets_in_gets_the_pages_or_a_link() {
    let scratch = Scratch::new("gwphone");
    let (phone, gateway) = (free_port(), free_port());
    let (_page, up) = bind_free();
    let home = scratch.0.join("home");
    let client = serve(&scratch, phone, gateway, &[], &[("HOME", home)]);
    let prefix = prefix_of(&client);
    let (list, link) = ("GET /api/pages", "POST /api/page-link");
    let (machines, theirs) = ("GET /api/page-machines", "GET /api/pages?machine=x");
    let sent = json!({"port": up, "path": "/"}).to_string();
    let json = "Content-Type: application/json\r\n";
    let other = format!("Tailscale-User-Login: you@example.com\r\n{json}");
    let nowhere = "0".repeat(64);
    let elsewhere = format!("{AS_OWNER}Sec-Fetch-Site: cross-site\r\n");
    let origin = format!("{AS_OWNER}Origin: https://example.com\r\n");
    let plain = "Tailscale-User-Login: me@example.com\r\nContent-Type: text/plain\r\n";
    for (expected, asked, prefix, more) in [
        (403, list, &prefix, json),
        (403, link, &prefix, json),
        (403, machines, &prefix, json),
        (403, theirs, &prefix, json),
        (403, list, &prefix, &*other),
        (403, link, &prefix, &*other),
        (403, machines, &prefix, &*other),
        (404, machines, &nowhere, AS_OWNER),
        (404, list, &nowhere, AS_OWNER),
        (404, link, &nowhere, AS_OWNER),
        (403, link, &prefix, &*elsewhere),
        (403, link, &prefix, &*origin),
        (415, link, &prefix, plain),
        (405, "POST /api/pages", &prefix, AS_OWNER),
        (405, "POST /api/page-machines", &prefix, AS_OWNER),
        (405, "GET /api/page-link", &prefix, AS_OWNER),
    ] {
        let answer = phone_says(phone, prefix, asked, more, &sent);
        assert_eq!(status(&answer), expected, "{asked} {more}");
        let said: Value = serde_json::from_str(&body(&answer)).unwrap();
        let fields: Vec<_> = said.as_object().unwrap().keys().collect();
        assert_eq!(fields, ["error"], "{asked} {more}");
    }
    // Let in, but not asked for as it must be.
    for bad in [
        json!([]),
        json!({}),
        json!({"port": 70000}),
        json!({"port": up, "path": 1}),
        json!({"port": up, "replace": "x"}),
    ] {
        let answer = phone_says(phone, &prefix, link, AS_OWNER, &bad.to_string());
        assert_eq!(status(&answer), 400, "{bad}: {}", text(&answer));
    }
    // None of those took an address: the owner's is the first link.
    assert_eq!(
        phone_pages(phone, &prefix),
        json!({"pages": [], "why": null})
    );
    let made = phone_link(phone, &prefix, &json!({"port": up}));
    let url = made["url"].as_str().unwrap_or_else(|| panic!("{made}"));
    assert!(url.starts_with(PUBLISHED), "{url}");
}

/// The phone's list says each page by its project, command and port, and
/// nothing else of it; why some may be missing, or none can be opened. The
/// rest of phone access answers while it is looked for.
#[test]
fn the_phone_lists_the_pages_of_projects_and_says_nothing_else_of_them() {
    let scratch = Scratch::new("gwlist");
    let home = scratch.0.join("home");
    let (shop, slow) = (home.join("shop"), home.join("slow"));
    let up = ProjectServer::start(&shop, false);
    // Told apart only once its time is up: the list takes that long.
    let _quiet = ProjectServer::start(&slow, true);
    std::fs::write(shop.join("package.json"), r#"{"name":"coffee-shop"}"#).unwrap();
    let state = scratch.0.join("state");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::set_permissions(&state, std::fs::Permissions::from_mode(0o700)).unwrap();
    let asleep = |id: &str, folder: &PathBuf| json!({"id": id, "title": id, "cwd": folder, "hibernated": true});
    let sessions = json!([asleep("a1", &shop), asleep("b1", &slow)]);
    std::fs::write(state.join("sessions.json"), sessions.to_string()).unwrap();
    let desktop = scratch.0.join("desktop");
    std::fs::create_dir_all(desktop.join("devices")).unwrap();
    let phone = free_port();
    let client = serve(
        &scratch,
        phone,
        free_port(),
        &[],
        &[
            ("HOME", home.clone()),
            ("GENTLE_SHELL_GPUI_DATA_DIR", desktop.clone()),
        ],
    );
    let prefix = prefix_of(&client);

    let listing = std::thread::spawn({
        let prefix = prefix.clone();
        move || phone_pages(phone, &prefix)
    });
    let mut meanwhile = 0;
    while !listing.is_finished() {
        let began = Instant::now();
        let answer = phone_says(phone, &prefix, "GET /api/workspaces", AS_OWNER, "");
        assert_eq!(status(&answer), 200, "{}", text(&answer));
        assert!(began.elapsed() < Duration::from_millis(1500));
        meanwhile += usize::from(!listing.is_finished());
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(meanwhile > 3, "{meanwhile}");
    let program = std::env::current_exe().unwrap();
    let command = program.file_name().unwrap().to_str().unwrap();
    let page = json!({"project": "coffee-shop", "command": command, "port": up.port});
    let listed = listing.join().unwrap();
    assert_eq!(listed, json!({"pages": [page], "why": null}));

    // The saved sessions can't be read: those of the sessions here.
    std::fs::write(state.join("sessions.json"), "{not json").unwrap();
    let listed = phone_pages(phone, &prefix);
    assert_eq!(listed["pages"], json!([page]));
    let missing = listed["why"].as_str().unwrap();
    assert!(missing.contains("sessions.json"), "{missing}");
    // Nor can the hub's port: no port is opened, and none is listed.
    std::fs::write(desktop.join("devices/hub.json"), "").unwrap();
    let listed = phone_pages(phone, &prefix);
    assert_eq!(listed["pages"], json!([]));
    let refused = listed["why"].as_str().unwrap();
    assert!(refused.contains("devices/hub.json"), "{refused}");
    for why in [missing, refused] {
        assert!(!why.contains(scratch.0.to_str().unwrap()), "{why}");
    }
}

/// A link the phone asks for is the one a client on this machine gets: it
/// opens its page once, only a port links open, and with every address taken
/// it says which pages are open, for the phone to name the one that goes. Its
/// address is in no log.
#[test]
fn the_phone_gets_links_as_this_machine_does_and_names_the_page_that_goes() {
    let scratch = Scratch::new("gwasks");
    let (one, two, three) = (Upstream::start(), Upstream::start(), Upstream::start());
    let (phone, gateway) = (free_port(), free_port());
    let client = serve(&scratch, phone, gateway, &["--web-local"], &[]);
    publish(&scratch, &[gateway, gateway + 1]);
    let prefix = prefix_of(&client);
    let key = key_of(&scratch);
    let ask = |sent: Value| phone_link(phone, &prefix, &sent);
    let shows = |listener: u16, page: &Upstream| {
        let cookies = cookies_of(&key, listener, page.port);
        let shown = status(&get_at(listener, "/", &format!("Cookie: {cookies}\r\n"))) == 207;
        if shown {
            page.next();
        }
        shown
    };
    // A port nothing answers on, mistyped say, takes no address: the first
    // link below still gets the first.
    let nobody = free_port();
    let why = format!("nothing answers on port {nobody} of this machine");
    let unanswered = json!({"error": why, "reason": "no-answer"});
    assert_eq!(ask(json!({"port": nobody})), unanswered);
    let here = json!({"type": "error", "id": "whole", "message": why, "reason": "no-answer"});
    assert_eq!(asked(&client, nobody, json!({})), here);
    let mut codes = Vec::new();
    // The link in `made`, at the address `at` this place: what follows it.
    let mut target = |made: &Value, at: u16| {
        let fields: Vec<_> = made.as_object().unwrap().keys().collect();
        assert_eq!(fields, ["url"], "{made}");
        let url = made["url"].as_str().unwrap();
        let target = url.strip_prefix(&address(at)).expect(url).to_string();
        codes.push(target.split_once("code=").expect(url).1.to_string());
        target
    };

    let link = target(&ask(json!({"port": one.port, "path": "/doc?x=1"})), 0);
    assert_eq!(goes_to(&get_at(gateway, &link, "")), "/doc?x=1");
    turned_away(&get_at(gateway, &link, ""), "code");
    assert!(shows(gateway, &one));

    // Refused for what a client here is.
    let refused = |port: u16, path: &str| {
        let why = ask_link(&client, port, path).unwrap_err();
        let said = ask(json!({"port": port, "path": path}));
        assert_eq!(said, json!({"error": why}));
    };
    refused(phone, "/");
    refused(gateway, "/");
    refused(0, "/");
    refused(two.port, "//elsewhere.example/");
    refused(two.port, "docs");

    let link = target(&ask(json!({"port": two.port})), 1);
    assert_eq!(goes_to(&get_at(gateway + 1, &link, "")), "/");
    // Every address taken: which are open, and nothing changes.
    let full = ask(json!({"port": three.port, "path": "/"}));
    let said = asked(&client, three.port, json!({}));
    assert_eq!(
        full,
        json!({"error": said["message"], "pages": said["pages"]})
    );
    let open = json!([
        {"port": one.port, "url": address(0)},
        {"port": two.port, "url": address(1)},
    ]);
    assert_eq!(full["pages"], open);
    assert!(shows(gateway, &one) && shows(gateway + 1, &two));
    // Nor for a port nothing answers on, with one named to go.
    let replace = json!({"replace": two.port});
    assert_eq!(asked(&client, nobody, replace), here);
    let named = json!({"port": nobody, "replace": two.port});
    assert_eq!(ask(named), unanswered);
    assert_eq!(ask(json!({"port": three.port}))["pages"], open);
    // The one named goes, once the new one is opened, and no other.
    let named = json!({"port": three.port, "path": "/", "replace": two.port});
    let link = target(&ask(named), 1);
    assert!(shows(gateway + 1, &two));
    assert_eq!(goes_to(&get_at(gateway + 1, &link, "")), "/");
    assert!(shows(gateway + 1, &three) && !shows(gateway + 1, &two));
    assert!(shows(gateway, &one));

    // Switched off, both say why, and there is no link.
    client
        .send(&json!({"type": "web", "shareLinks": false}))
        .unwrap();
    wait_for("the links off", Duration::from_secs(10), || {
        TcpStream::connect(("127.0.0.1", gateway)).is_err()
    });
    let why = ask_link(&client, one.port, "/").unwrap_err();
    assert!(why.starts_with("links aren't shared"), "{why}");
    assert_eq!(ask(json!({"port": one.port})), json!({"error": why}));
    assert_eq!(
        phone_pages(phone, &prefix),
        json!({"pages": [], "why": why})
    );

    let log = std::fs::read_to_string(scratch.0.join("state/server.log")).unwrap();
    assert_eq!(codes.len(), 3);
    for code in codes {
        assert!(!log.contains(&code), "{log}");
    }
}
