//! Another machine's ports, end to end: the relay's TCP streams
//! (`tcp_open`, `tcp_data`, `tcp_ack`, `tcp_close`) a server opens to its
//! own loopback for its machine's owner, each direction held to its window, and phone access's `api/previews` listing what
//! every machine of the host serves (a machine reached over a stand-in
//! `ssh`). The "dev servers" are stub listeners on this machine.
#![cfg(unix)]

use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use pi_rpc::remote::relay;
use pi_rpc::remote::{Connection, Stream, plain};
use serde_json::{Value, json};

const SERVER: &str = env!("CARGO_BIN_EXE_gentle-shell-server");

/// The most bytes one `tcp_data` carries.
const CHUNK: usize = 16 * 1024;

/// The most bytes of a stream one side sends the other unacknowledged
/// (`tcp_ack`).
const WINDOW: usize = 1024 * 1024;

/// Why a stream ends when more of its data came than its window allows.
const OVERRUN: &str = "more data came than the stream's window allows";

/// Why a stream ends when more of it was acknowledged than it sent.
const OVERACK: &str = "more bytes were acknowledged than the stream sent";

/// Listing previews probes every loopback listener of this machine, other
/// tests' stubs too, which counts against their connections: it runs alone
/// ([`probing`]), the others together ([`counting`]).
static PROBES: std::sync::RwLock<()> = std::sync::RwLock::new(());

fn counting() -> std::sync::RwLockReadGuard<'static, ()> {
    PROBES
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn probing() -> std::sync::RwLockWriteGuard<'static, ()> {
    PROBES
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A temporary home for a server's state, a stand-in agent and the desktop
/// app's data folder; the server is stopped and the folder removed when
/// dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        // Short: the socket path must fit in sun_path.
        let dir = std::env::temp_dir().join(format!("gst-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("app")).unwrap();
        // A stand-in agent that stays until the server lets go of it, so a
        // session opened stays listed.
        let agent = dir.join("gentle-shell");
        std::fs::write(&agent, "#!/bin/sh\nexec cat >/dev/null\n").unwrap();
        executable(&agent);
        Self(dir)
    }

    fn command(&self, arg: &str) -> Command {
        let mut command = Command::new(SERVER);
        command
            .arg(arg)
            .env("GENTLE_SHELL_SERVER_DIR", self.0.join("state"))
            .env("GENTLE_SHELL_BIN", self.0.join("gentle-shell"))
            // The desktop app's folder: never the real one.
            .env("GENTLE_SHELL_GPUI_DATA_DIR", self.0.join("app"))
            // No Tailscale unless a test stands one in.
            .env("GENTLE_SHELL_TAILSCALE", self.0.join("no-tailscale"));
        for key in relay::LAUNCH_ENV {
            command.env_remove(key);
        }
        command
    }

    fn start(&self, args: &[String], env: &[(&str, &Path)]) {
        let started = self
            .command("start")
            .args(args)
            .envs(env.iter().map(|(key, value)| (*key, value)))
            .output()
            .unwrap();
        assert!(started.status.success(), "{started:?}");
    }

    /// A client through `stdio` (as SSH reaches the server), past `hello`,
    /// with the server's.
    fn client(&self) -> (Connection, Value) {
        let child = self
            .command("stdio")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let connection = Connection::plain(Stream::Child(child), "test".into()).unwrap();
        connection.send(&plain::hello()).unwrap();
        let hello = message_within(&connection, Duration::from_secs(20)).expect("hello");
        plain::check_hello(&hello).unwrap();
        (connection, hello)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = self.command("stop").output();
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// A loopback port nothing listens on, from 17500-19999: below every
/// system's ephemeral range (Linux 32768-60999, macOS 49152-65535), where
/// port 0 and outgoing connections take theirs, so none of those lands on
/// it meanwhile. The other test files pick theirs apart: gateway.rs
/// 10000-12499, remote_gateway.rs 12500-14999, previews.rs 15000-17499,
/// server.rs 20000-29999. Still only free when looked at: a stub on one
/// takes another when it was taken first ([`listen`]).
fn free_port() -> u16 {
    static CALLS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let call = CALLS.fetch_add(1, Ordering::SeqCst);
    let start = ((std::process::id() + call * 101) % 2_500) as u16;
    (0..2_500)
        .map(|step| 17_500 + (start + step * 7) % 2_500)
        .find(|port| TcpStream::connect(("127.0.0.1", *port)).is_err())
        .expect("a free port")
}

/// The next message `connection` gets within `deadline`, if any. Read
/// here, not on a thread of its own: one that comes too late stays for
/// the next call instead of going to a reader nobody waits on.
fn message_within(connection: &Connection, deadline: Duration) -> Option<Value> {
    let incoming = connection.incoming();
    let until = Instant::now() + deadline;
    loop {
        match incoming.try_recv() {
            Ok(message) => return Some(message),
            Err(error) if error.is_closed() => return None,
            Err(_) => {}
        }
        if Instant::now() >= until {
            return None;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The next message, whatever it is, within ten seconds.
fn next_on(connection: &Connection) -> Value {
    message_within(connection, Duration::from_secs(10)).expect("a message within ten seconds")
}

/// The next message of `kind` (others skipped), within ten seconds.
fn next(connection: &Connection, kind: &str) -> Value {
    let mut skipped = Vec::new();
    loop {
        let message = message_within(connection, Duration::from_secs(10))
            .unwrap_or_else(|| panic!("no {kind} came, only {skipped:?}"));
        if message["type"] == kind {
            return message;
        }
        skipped.push(message);
    }
}

/// Wait up to ten seconds for `done`.
fn wait_for(what: &str, done: impl Fn() -> bool) {
    let until = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < until, "{what} never happened");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A stub listener: how many of the tests' connections it took, how many
/// of them ended (the other side closed them), and how many it hasn't
/// told from a probe yet.
struct Stub {
    port: u16,
    accepted: Arc<AtomicUsize>,
    closed: Arc<AtomicUsize>,
    pending: Arc<AtomicUsize>,
}

impl Stub {
    /// The stub took exactly `expected` of the tests' connections: checked
    /// once that many came and none is left to tell from a probe, or after
    /// two seconds.
    fn assert_accepted(&self, expected: usize) {
        let until = Instant::now() + Duration::from_secs(2);
        while (self.accepted.load(Ordering::SeqCst) != expected
            || self.pending.load(Ordering::SeqCst) != 0)
            && Instant::now() < until
        {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            self.accepted.load(Ordering::SeqCst),
            expected,
            "connections the stub on port {} took",
            self.port
        );
    }
}

/// How another process of this machine probing every loopback listener
/// starts (one listing previews: telling whether it speaks HTTP, then
/// asking its title; a hook asking what serves there): never how one of the
/// tests' streams does.
const PROBES_START: [&[u8]; 2] = [b"GET / HTTP/1.", b"GET / x HTTP/1."];

/// How long a new connection has to show it is a probe.
const PROBE_WAIT: Duration = Duration::from_millis(250);

/// Whether `socket` starts as one of [`PROBES_START`] within
/// [`PROBE_WAIT`]; nothing of it is read.
fn is_probe(socket: &TcpStream) -> bool {
    let until = Instant::now() + PROBE_WAIT;
    let longest = PROBES_START.iter().map(|probe| probe.len()).max().unwrap();
    let mut first = vec![0u8; longest];
    loop {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() || socket.set_read_timeout(Some(left)).is_err() {
            return false;
        }
        let seen = match socket.peek(&mut first) {
            Ok(seen) => seen,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return false,
        };
        let first = &first[..seen];
        if PROBES_START.iter().any(|probe| first.starts_with(probe)) {
            return true;
        }
        if seen == 0 || !PROBES_START.iter().any(|probe| probe.starts_with(first)) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A stub on `port` (a free one when `None`) serving each of the tests'
/// connections with `serve`; a probe from another process gets a 404 and
/// counts for nothing.
fn stub(port: Option<u16>, serve: fn(TcpStream)) -> Stub {
    listen(port, serve, true)
}

/// A stub serving [`page`] to every connection, probes too: what lists
/// previews probes it for its title.
fn site() -> Stub {
    listen(None, page, false)
}

fn listen(port: Option<u16>, serve: fn(TcpStream), ignore_probes: bool) -> Stub {
    let (listener, port) = match port {
        Some(port) => (TcpListener::bind(("127.0.0.1", port)).unwrap(), port),
        None => (0..100)
            .find_map(|_| {
                let port = free_port();
                Some((TcpListener::bind(("127.0.0.1", port)).ok()?, port))
            })
            .expect("a free port could be bound"),
    };
    let counter = || Arc::new(AtomicUsize::new(0));
    let (accepted, closed, pending) = (counter(), counter(), counter());
    let (taken, ended, telling) = (accepted.clone(), closed.clone(), pending.clone());
    std::thread::spawn(move || {
        for socket in listener.incoming() {
            let Ok(mut socket) = socket else { return };
            telling.fetch_add(1, Ordering::SeqCst);
            let (taken, ended, telling) = (taken.clone(), ended.clone(), telling.clone());
            std::thread::spawn(move || {
                if ignore_probes && is_probe(&socket) {
                    telling.fetch_sub(1, Ordering::SeqCst);
                    let _ = socket.read(&mut [0u8; 1024]);
                    let _ = socket.write_all(
                        b"HTTP/1.0 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                    return;
                }
                let _ = socket.set_read_timeout(None);
                // Counted before it stops pending: never seen as neither.
                taken.fetch_add(1, Ordering::SeqCst);
                telling.fetch_sub(1, Ordering::SeqCst);
                serve(socket);
                ended.fetch_add(1, Ordering::SeqCst);
            });
        }
    });
    Stub {
        port,
        accepted,
        closed,
        pending,
    }
}

/// Echo what comes until the other side closes.
fn echo(mut socket: TcpStream) {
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

/// Read nothing, for longer than any test waits.
fn sit(socket: TcpStream) {
    std::thread::sleep(Duration::from_secs(120));
    drop(socket);
}

/// Say "bye" and close.
fn bye(mut socket: TcpStream) {
    let _ = socket.write_all(b"bye");
}

/// `len` bytes of a pattern that never repeats within a window, from
/// byte `from` of it.
fn pattern(from: usize, len: usize) -> Vec<u8> {
    (from..from + len).map(|i| (i % 251) as u8).collect()
}

/// Send [`pattern`] for ever, until the write fails.
fn flood(mut socket: TcpStream) {
    let mut at = 0;
    while socket.write_all(&pattern(at, 8192)).is_ok() {
        at += 8192;
    }
}

/// How much [`slow_sink`] reads.
const UPLOAD: usize = 3 * WINDOW + 12_345;

/// Read nothing for two seconds, then [`UPLOAD`] bytes, and say whether
/// they were [`pattern`] exactly.
fn slow_sink(mut socket: TcpStream) {
    std::thread::sleep(Duration::from_secs(2));
    let mut all = vec![0u8; UPLOAD];
    if socket.read_exact(&mut all).is_err() {
        return;
    }
    let exact = all == pattern(0, UPLOAD);
    let _ = socket.write_all(if exact { b"exact" } else { b"wrong" });
}

/// Answer one HTTP request with a titled page, then close.
fn page(mut socket: TcpStream) {
    let mut head = Vec::new();
    let mut chunk = [0u8; 1024];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        match socket.read(&mut chunk) {
            Ok(0) | Err(_) => return,
            Ok(read) => head.extend_from_slice(&chunk[..read]),
        }
    }
    let _ = socket.write_all(
        b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\r\n\
          <!doctype html><html><head><title>Remote Stub</title></head></html>",
    );
}

/// How long [`answer_and_close`]'s answer is: one window and four pieces.
const LONG_ANSWER: usize = WINDOW + 4 * CHUNK;

/// Send [`LONG_ANSWER`] bytes of [`pattern`] at once, reading nothing,
/// then close.
fn answer_and_close(mut socket: TcpStream) {
    let _ = socket.write_all(&pattern(0, LONG_ANSWER));
}

/// What [`early_answer`] answers.
const EARLY_ANSWER: &[u8] = b"HTTP/1.1 413 Payload Too Large\r\nContent-Length: 0\r\n\r\n";

/// Read one HTTP request's head, answer it at once and close, its body
/// left unread.
fn early_answer(mut socket: TcpStream) {
    let mut head = Vec::new();
    let mut chunk = [0u8; 1024];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        match socket.read(&mut chunk) {
            Ok(0) | Err(_) => return,
            Ok(read) => head.extend_from_slice(&chunk[..read]),
        }
    }
    let _ = socket.write_all(EARLY_ANSWER);
}

/// Open a stream to `port`: its id.
fn open(client: &Connection, id: &str, port: u16) -> String {
    client
        .send(&json!({"type": "tcp_open", "id": id, "port": port}))
        .unwrap();
    let opened = next(client, "tcp_opened");
    let stream = opened["stream"].as_str().expect("a stream id").to_string();
    assert_eq!(
        opened,
        json!({"type": "tcp_opened", "id": id, "stream": stream, "deviceHub": false})
    );
    stream
}

fn send(client: &Connection, stream: &str, data: &[u8]) {
    client
        .send(&json!({"type": "tcp_data", "stream": stream, "data": BASE64.encode(data)}))
        .unwrap();
}

/// Acknowledge `bytes` of `stream`.
fn ack(client: &Connection, stream: &str, bytes: usize) {
    client
        .send(&json!({"type": "tcp_ack", "stream": stream, "bytes": bytes}))
        .unwrap();
}

/// `message`'s data, when it is `tcp_data` of `stream`.
fn data_of(message: &Value, stream: &str) -> Option<Vec<u8>> {
    if message["type"] != "tcp_data" || message["stream"] != stream {
        return None;
    }
    Some(BASE64.decode(message["data"].as_str().unwrap()).unwrap())
}

/// What `stream` sends until at least `len` bytes came, each piece at most
/// [`CHUNK`].
fn received(client: &Connection, stream: &str, len: usize) -> Vec<u8> {
    let mut data = Vec::new();
    while data.len() < len {
        let message = next(client, "tcp_data");
        assert_eq!(message["stream"], stream, "{message}");
        let piece = BASE64.decode(message["data"].as_str().unwrap()).unwrap();
        assert!(!piece.is_empty() && piece.len() <= CHUNK, "{}", piece.len());
        data.extend(piece);
    }
    data
}

/// The owner (a client of this machine, as SSH reaches it) opens a stream
/// to a port and gets the bytes it sends back exactly, in pieces of at
/// most 16 KiB; a larger piece is refused naming the stream; closing it
/// closes the port's connection, after which the stream is no more.
#[test]
fn the_owner_streams_bytes_both_ways_exactly() {
    let _counting = counting();
    let scratch = Scratch::new("echo");
    let (client, hello) = scratch.client();
    assert!(plain::runs_tcp(&hello), "{hello}");
    let echoing = stub(None, echo);
    let stream = open(&client, "o1", echoing.port);

    let sent: Vec<u8> = (0..40_000u32).map(|i| (i * 7 % 256) as u8).collect();
    for piece in sent.chunks(CHUNK) {
        send(&client, &stream, piece);
    }
    assert!(received(&client, &stream, sent.len()) == sent);

    client
        .send(&json!({"type": "tcp_data", "stream": stream,
            "data": BASE64.encode(vec![1u8; CHUNK + 1])}))
        .unwrap();
    assert_eq!(
        next(&client, "error"),
        json!({"type": "error", "stream": stream,
            "message": "data must be base64 of at most 16384 bytes"})
    );
    // Still open.
    send(&client, &stream, b"z");
    assert_eq!(received(&client, &stream, 1), b"z");

    client
        .send(&json!({"type": "tcp_close", "stream": stream}))
        .unwrap();
    assert_eq!(
        next(&client, "tcp_closed"),
        json!({"type": "tcp_closed", "stream": stream, "reason": "closed"})
    );
    wait_for("the port's connection closed", || {
        echoing.closed.load(Ordering::SeqCst) == 1
    });
    send(&client, &stream, b"late");
    assert_eq!(
        next(&client, "error"),
        json!({"type": "error", "stream": stream, "message": "there is no such stream"})
    );
    echoing.assert_accepted(1);
}

/// A stream's answer says whether its port is that machine's device hub's,
/// by the desktop app's record as it opens, whether or not a hub is ready
/// there; it opens all the same. A record that can't be read or names no
/// port isn't no record: it can't tell.
#[test]
fn a_stream_says_whether_its_port_is_the_device_hub() {
    let _counting = counting();
    let scratch = Scratch::new("hubsaid");
    let (hub, other) = (stub(None, echo), stub(None, echo));
    let (client, _) = scratch.client();
    let said = |port: u16| {
        client
            .send(&json!({"type": "tcp_open", "id": "o", "port": port}))
            .unwrap();
        let opened = next(&client, "tcp_opened");
        client
            .send(&relay::tcp_close(opened["stream"].as_str().unwrap()))
            .unwrap();
        next(&client, "tcp_closed");
        opened["deviceHub"].clone()
    };
    assert_eq!(said(hub.port), json!(false), "no record");
    let record = scratch.0.join("app/devices/hub.json");
    std::fs::create_dir_all(record.parent().unwrap()).unwrap();
    std::fs::write(&record, json!({"port": hub.port, "pid": 1}).to_string()).unwrap();
    assert_eq!(said(hub.port), json!(true));
    assert_eq!(said(other.port), json!(false));
    std::fs::write(&record, "{\"port\":").unwrap();
    assert_eq!(said(hub.port), Value::Null);
    assert_eq!(said(other.port), Value::Null);
    std::fs::remove_file(&record).unwrap();
    std::fs::create_dir(&record).unwrap();
    assert_eq!(said(other.port), Value::Null);
}

/// Port 0, the server's own phone access and preview gateway ports (even
/// with something else listening there), a field it doesn't read and a
/// port nothing answers on are refused with why, and nothing is connected.
#[test]
fn ports_the_server_may_not_open_are_refused() {
    let _counting = counting();
    let scratch = Scratch::new("refuse");
    let (phone, gateway) = (free_port(), free_port());
    scratch.start(
        &[format!("--web={phone}"), format!("--web-gateway={gateway}")],
        &[],
    );
    // Not the host: phone access doesn't serve, and stubs take its ports.
    let own = [stub(Some(phone), echo), stub(Some(gateway), echo)];
    let (client, _) = scratch.client();
    for (id, port) in [("a", phone), ("b", gateway)] {
        client
            .send(&json!({"type": "tcp_open", "id": id, "port": port}))
            .unwrap();
        assert_eq!(
            next(&client, "error"),
            json!({"type": "error", "id": id,
                "message": "that port is this server's own (phone access or the preview gateway)"})
        );
    }
    let nothing = free_port();
    for (message, why) in [
        (
            json!({"type": "tcp_open", "id": "z", "port": 0}),
            "port must be a number from 1 to 65535".to_string(),
        ),
        (
            json!({"type": "tcp_open", "id": "z", "port": own[0].port, "host": "10.0.0.1"}),
            "tcp_open accepts only type, id and port".to_string(),
        ),
        (
            json!({"type": "tcp_open", "id": "z", "port": nothing}),
            format!("nothing answers on port {nothing} of this machine"),
        ),
    ] {
        client.send(&message).unwrap();
        assert_eq!(
            next(&client, "error"),
            json!({"type": "error", "id": "z", "message": why})
        );
    }
    for stub in &own {
        stub.assert_accepted(0);
    }
}

/// A port that closes its connection ends the stream: what it sent first,
/// then `tcp_closed` saying so, and nothing after.
#[test]
fn a_stream_ends_when_its_port_closes_it() {
    let _counting = counting();
    let scratch = Scratch::new("bye");
    let (client, _) = scratch.client();
    let closing = stub(None, bye);
    let stream = open(&client, "o1", closing.port);
    assert_eq!(received(&client, &stream, 3), b"bye");
    assert_eq!(
        next(&client, "tcp_closed"),
        json!({"type": "tcp_closed", "stream": stream,
            "reason": "the port closed the connection"})
    );
    send(&client, &stream, b"late");
    assert_eq!(
        next(&client, "error"),
        json!({"type": "error", "stream": stream, "message": "there is no such stream"})
    );
}

/// A client's streams close with its connection; another client's go on.
#[test]
fn streams_close_when_their_client_leaves() {
    let _counting = counting();
    let scratch = Scratch::new("drop");
    let echoing = stub(None, echo);
    let (other, _) = scratch.client();
    let kept = open(&other, "k", echoing.port);
    let (client, _) = scratch.client();
    let first = open(&client, "o1", echoing.port);
    let second = open(&client, "o2", echoing.port);
    // One at a time: two streams' echoes come in no set order.
    send(&client, &first, b"1");
    assert_eq!(received(&client, &first, 1), b"1");
    send(&client, &second, b"2");
    assert_eq!(received(&client, &second, 1), b"2");
    drop(client);
    wait_for("both streams closed", || {
        echoing.closed.load(Ordering::SeqCst) == 2
    });
    send(&other, &kept, b"still");
    assert_eq!(received(&other, &kept, 5), b"still");
}

/// A client can't reach another client's stream, not even by its id:
/// sending to it or closing it is "there is no such stream", and the
/// stream goes on for its own client.
#[test]
fn a_client_cannot_reach_another_clients_stream() {
    let _counting = counting();
    let scratch = Scratch::new("cross");
    let echoing = stub(None, echo);
    let (owner, _) = scratch.client();
    let (intruder, _) = scratch.client();
    let stream = open(&owner, "o", echoing.port);
    send(&intruder, &stream, b"intruder");
    assert_eq!(
        next(&intruder, "error"),
        json!({"type": "error", "stream": stream, "message": "there is no such stream"})
    );
    intruder
        .send(&json!({"type": "tcp_close", "stream": stream}))
        .unwrap();
    assert_eq!(
        next(&intruder, "error"),
        json!({"type": "error", "stream": stream, "message": "there is no such stream"})
    );
    send(&owner, &stream, b"mine");
    assert_eq!(received(&owner, &stream, 4), b"mine");
    echoing.assert_accepted(1);
}

/// Stopping the server ends every stream saying so, and closes their
/// connections to the port.
#[test]
fn stopping_the_server_closes_every_stream_saying_so() {
    let _counting = counting();
    let scratch = Scratch::new("stop");
    let echoing = stub(None, echo);
    scratch.start(&[], &[]);
    let (client, _) = scratch.client();
    let mut streams = vec![
        open(&client, "o1", echoing.port),
        open(&client, "o2", echoing.port),
    ];
    let stopped = scratch.command("stop").output().unwrap();
    assert!(stopped.status.success(), "{stopped:?}");
    let mut closed: Vec<String> = (0..2)
        .map(|_| {
            let message = next(&client, "tcp_closed");
            assert_eq!(message["reason"], "the server stopped", "{message}");
            message["stream"].as_str().unwrap().to_string()
        })
        .collect();
    closed.sort();
    streams.sort();
    assert_eq!(closed, streams);
    wait_for("the port's connections closed", || {
        echoing.closed.load(Ordering::SeqCst) == 2
    });
}

/// A port listening only on `::1` is reached there (skipped where `::1`
/// can't be bound).
#[test]
fn a_port_only_on_ipv6_loopback_is_reached() {
    // Alone: its port looks free on `127.0.0.1`, where another test's stub
    // could take it and get this stream instead.
    let _probing = probing();
    let port = free_port();
    let Ok(listener) = TcpListener::bind(("::1", port)) else {
        eprintln!("skipped: ::1 port {port} can't be bound here");
        return;
    };
    // Until the test ends, then the port is free again: a later test's
    // nothing-listens-there port may be this one.
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let serving = done.clone();
    std::thread::spawn(move || {
        for socket in listener.incoming().flatten() {
            if serving.load(Ordering::SeqCst) {
                return;
            }
            std::thread::spawn(move || echo(socket));
        }
    });
    let scratch = Scratch::new("six");
    let (client, _) = scratch.client();
    let stream = open(&client, "o", port);
    send(&client, &stream, b"six");
    assert_eq!(received(&client, &stream, 3), b"six");
    done.store(true, Ordering::SeqCst);
    let _ = TcpStream::connect(("::1", port));
}

/// A port that isn't a whole number from 1 to 65535 and a field the
/// message doesn't take are refused exactly (a refusal names the session a
/// message is about, as any refusal does), and nothing is connected.
#[test]
fn stream_messages_with_odd_fields_are_refused() {
    let _counting = counting();
    let scratch = Scratch::new("odd");
    let echoing = stub(None, echo);
    let (client, _) = scratch.client();
    let port = "port must be a number from 1 to 65535";
    let only = "tcp_open accepts only type, id and port";
    for (message, refusal) in [
        (
            json!({"type": "tcp_open", "id": "a", "port": 5173.0}),
            json!({"type": "error", "id": "a", "message": port}),
        ),
        (
            json!({"type": "tcp_open", "id": "a", "port": -1}),
            json!({"type": "error", "id": "a", "message": port}),
        ),
        (
            json!({"type": "tcp_open", "id": "a", "port": echoing.port, "address": "::1"}),
            json!({"type": "error", "id": "a", "message": only}),
        ),
        (
            json!({"type": "tcp_open", "id": "a", "port": echoing.port, "session": "x"}),
            json!({"type": "error", "id": "a", "session": "x", "message": only}),
        ),
    ] {
        client.send(&message).unwrap();
        assert_eq!(next(&client, "error"), refusal, "{message}");
    }
    client
        .send(&json!({"type": "previews", "id": "p", "extra": 1}))
        .unwrap();
    assert_eq!(
        next(&client, "error"),
        json!({"type": "error", "id": "p", "message": "previews accepts only type and id"})
    );
    echoing.assert_accepted(0);
}

/// A port that never reads holds back only its own stream: the client
/// fills the stream's window and the stream stays open, its other
/// messages answered; one byte beyond the window ends the stream, saying
/// so. The window's state is counted, never guessed: what the client sent
/// less what the server acknowledged (every `tcp_ack` that came) is what
/// the server holds against the window, or more while an ack is on its
/// way.
#[test]
fn a_port_that_never_reads_holds_only_its_stream_and_more_than_the_window_ends_it() {
    let _counting = counting();
    let scratch = Scratch::new("stall");
    let stalled = stub(None, sit);
    let (client, _) = scratch.client();
    let stream = open(&client, "o", stalled.port);
    let mut unacked = 0;
    let fill = |unacked: &mut usize| {
        while *unacked < WINDOW {
            let size = CHUNK.min(WINDOW - *unacked);
            send(&client, &stream, &vec![9u8; size]);
            *unacked += size;
        }
    };
    // Take an ack of the stream off `unacked`.
    let acked = |message: &Value, unacked: &mut usize| {
        assert_eq!(message["stream"], stream.as_str(), "{message}");
        let bytes = message["bytes"].as_u64().unwrap() as usize;
        assert!(bytes > 0 && bytes <= *unacked, "{message}");
        *unacked -= bytes;
    };
    fill(&mut unacked);
    // The connection's other messages are answered meanwhile: within
    // `next`'s ten seconds, where waiting on the port would take the 30 s a
    // write to it may wait.
    client.send(&json!({"type": "list"})).unwrap();
    loop {
        let message = next_on(&client);
        match message["type"].as_str() {
            Some("sessions") => break,
            Some("tcp_ack") => acked(&message, &mut unacked),
            _ => panic!("{message}"),
        }
    }
    // One byte beyond the window as counted: the server's is full, and the
    // stream ends; or an ack was on its way, which comes, and the window
    // is filled again.
    loop {
        fill(&mut unacked);
        send(&client, &stream, b"!");
        unacked += 1;
        let message = next_on(&client);
        match message["type"].as_str() {
            Some("tcp_ack") => acked(&message, &mut unacked),
            Some("tcp_closed") => {
                assert_eq!(
                    message,
                    json!({"type": "tcp_closed", "stream": stream, "reason": OVERRUN})
                );
                break;
            }
            _ => panic!("{message}"),
        }
    }
    send(&client, &stream, b"late");
    assert_eq!(
        next(&client, "error"),
        json!({"type": "error", "stream": stream, "message": "there is no such stream"})
    );
}

/// A client that doesn't acknowledge what a port sends gets one window of
/// it (one piece more at most) and then nothing, while its other messages
/// and streams go on at once; acknowledging lets the rest come, byte for
/// byte.
#[test]
fn a_client_that_does_not_acknowledge_gets_one_window_and_stays_answered() {
    let _counting = counting();
    let scratch = Scratch::new("window");
    let flooding = stub(None, flood);
    let echoing = stub(None, echo);
    let (client, _) = scratch.client();
    let stream = open(&client, "f", flooding.port);
    // The port always has more: exactly one window comes.
    let mut got = received(&client, &stream, WINDOW);
    assert_eq!(got.len(), WINDOW);
    // And nothing more, while it isn't acknowledged; the connection's
    // other messages and streams are answered meanwhile (within `next`'s
    // ten seconds).
    client.send(&json!({"type": "list"})).unwrap();
    let answer = next_on(&client);
    assert_eq!(answer["type"], "sessions", "{answer}");
    let other = open(&client, "e", echoing.port);
    send(&client, &other, b"still");
    assert_eq!(received(&client, &other, 5), b"still");
    assert_eq!(message_within(&client, Duration::from_millis(500)), None);

    let mut acked = 0;
    while got.len() < 4 * WINDOW {
        if acked < got.len() {
            ack(&client, &stream, got.len() - acked);
            acked = got.len();
        }
        let message = next(&client, "tcp_data");
        got.extend(data_of(&message, &stream).unwrap_or_else(|| panic!("{message}")));
    }
    assert!(got == pattern(0, got.len()), "not the port's bytes");
    client
        .send(&json!({"type": "tcp_close", "stream": stream}))
        .unwrap();
    wait_for("the port's connection closed", || {
        flooding.closed.load(Ordering::SeqCst) == 1
    });
}

/// An upload larger than the window to a port that reads late arrives
/// whole once it reads: the client sends as the server acknowledges, and
/// the stream is never cut.
#[test]
fn an_upload_larger_than_the_window_reaches_a_slow_port_whole() {
    let _counting = counting();
    let scratch = Scratch::new("upload");
    let sink = stub(None, slow_sink);
    let (client, _) = scratch.client();
    let stream = open(&client, "u", sink.port);
    let data = pattern(0, UPLOAD);
    let (mut sent, mut acked) = (0, 0);
    let until = Instant::now() + Duration::from_secs(30);
    while sent < UPLOAD {
        let size = CHUNK.min(UPLOAD - sent);
        if sent - acked + size <= WINDOW {
            send(&client, &stream, &data[sent..sent + size]);
            sent += size;
            continue;
        }
        let left = until.saturating_duration_since(Instant::now());
        let message = message_within(&client, left)
            .unwrap_or_else(|| panic!("{acked} of {sent} acknowledged, then nothing"));
        match message["type"].as_str() {
            Some("tcp_ack") => {
                assert_eq!(message["stream"], stream.as_str(), "{message}");
                acked += message["bytes"].as_u64().unwrap() as usize;
                assert!(acked <= sent, "{acked} of {sent}");
            }
            _ => panic!("{message}"),
        }
    }
    assert_eq!(received(&client, &stream, 5), b"exact");
    assert_eq!(
        next(&client, "tcp_closed"),
        json!({"type": "tcp_closed", "stream": stream,
            "reason": "the port closed the connection"})
    );
}

/// Acknowledging more than a stream sent ends it, saying so; an
/// acknowledgement that isn't one is refused naming the stream, which
/// goes on.
#[test]
fn acknowledging_more_than_was_sent_ends_the_stream() {
    let _counting = counting();
    let scratch = Scratch::new("overack");
    let echoing = stub(None, echo);
    let (client, _) = scratch.client();
    let stream = open(&client, "o", echoing.port);
    let bytes = "bytes must be a whole number from 1 to 1048576";
    for (message, why) in [
        (
            json!({"type": "tcp_ack", "stream": stream, "bytes": 0}),
            bytes,
        ),
        (
            json!({"type": "tcp_ack", "stream": stream, "bytes": WINDOW + 1}),
            bytes,
        ),
        (
            json!({"type": "tcp_ack", "stream": stream, "bytes": "3"}),
            bytes,
        ),
        (
            json!({"type": "tcp_ack", "stream": stream, "bytes": 3, "port": 22}),
            "tcp_ack accepts only type, stream and bytes",
        ),
    ] {
        client.send(&message).unwrap();
        assert_eq!(
            next(&client, "error"),
            json!({"type": "error", "stream": stream, "message": why}),
            "{message}"
        );
    }
    send(&client, &stream, b"abc");
    assert_eq!(received(&client, &stream, 3), b"abc");
    ack(&client, &stream, 4);
    assert_eq!(
        next(&client, "tcp_closed"),
        json!({"type": "tcp_closed", "stream": stream, "reason": OVERACK})
    );
    ack(&client, &stream, 1);
    assert_eq!(
        next(&client, "error"),
        json!({"type": "error", "stream": stream, "message": "there is no such stream"})
    );
}

/// At most 32 streams per connection: the next is refused until one
/// closes, while another connection still opens its own.
#[test]
fn streams_per_connection_are_capped() {
    let _counting = counting();
    let scratch = Scratch::new("cap");
    let echoing = stub(None, echo);
    let (client, _) = scratch.client();
    let streams: Vec<String> = (0..32)
        .map(|n| open(&client, &format!("o{n}"), echoing.port))
        .collect();
    client
        .send(&json!({"type": "tcp_open", "id": "o32", "port": echoing.port}))
        .unwrap();
    assert_eq!(
        next(&client, "error"),
        json!({"type": "error", "id": "o32",
            "message": "at most 32 streams may be open on one connection"})
    );
    let (other, _) = scratch.client();
    open(&other, "x", echoing.port);
    client
        .send(&json!({"type": "tcp_close", "stream": streams[0]}))
        .unwrap();
    next(&client, "tcp_closed");
    open(&client, "o33", echoing.port);
    echoing.assert_accepted(34);
}

/// A stand-in `tailscale` CLI in `scratch` that puts this machine's
/// tailnet address on loopback: `status` from `status.json`, owned by user
/// 7, and `whois` from `whois.json`.
fn stand_in_tailscale(scratch: &Scratch) -> PathBuf {
    let status = json!({
        "BackendState": "Running",
        "Self": {"UserID": 7, "Tags": null, "TailscaleIPs": ["127.0.0.1"],
            "DNSName": "box.tail1234.ts.net."},
        "User": {"7": {"ID": 7, "LoginName": "me@example.com"}}
    });
    std::fs::write(scratch.0.join("status.json"), status.to_string()).unwrap();
    let tailscale = scratch.0.join("tailscale");
    std::fs::write(
        &tailscale,
        format!(
            "#!/bin/sh\ncase \"$1\" in status) cat '{dir}/status.json' ;; \
             whois) cat '{dir}/whois.json' ;; esac\n",
            dir = scratch.0.display()
        ),
    )
    .unwrap();
    executable(&tailscale);
    tailscale
}

/// Who calls over the tailnet, as the stand-in `tailscale whois` says.
fn tailnet_caller(scratch: &Scratch, user: i64) {
    let whois = json!({
        "Node": {"ComputedName": "laptop"},
        "UserProfile": {"ID": user, "LoginName": format!("user{user}@example.com")}
    });
    std::fs::write(scratch.0.join("whois.json"), whois.to_string()).unwrap();
}

/// Dial the tailnet listener on loopback `port`, past `hello`.
fn dial_tailnet(port: u16) -> Connection {
    let socket = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let connection = Connection::plain(Stream::Tcp(socket), "test".into()).unwrap();
    plain::greet(&connection, Duration::from_secs(10))
        .unwrap()
        .expect("hello");
    connection
}

/// `method` `target` on phone access at `phone` under `prefix`, as this
/// machine asks it: its status and JSON body (null when it isn't JSON).
fn http((phone, prefix): (u16, &str), method: &str, target: &str, body: &Value) -> (u16, Value) {
    let mut socket = TcpStream::connect(("127.0.0.1", phone)).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(40)))
        .unwrap();
    let body = if body.is_null() {
        String::new()
    } else {
        body.to_string()
    };
    write!(
        socket,
        "{method} /{prefix}{target} HTTP/1.1\r\nHost: 127.0.0.1:{phone}\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut answer = String::new();
    socket.read_to_string(&mut answer).unwrap();
    let (head, body) = answer.split_once("\r\n\r\n").unwrap();
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    (status, serde_json::from_str(body).unwrap_or(Value::Null))
}

/// Phone access's prefix, once the next `hosting` says it serves.
fn serving(client: &Connection) -> String {
    loop {
        let web = relay::WebStatus::parse(&next(client, "hosting")).expect("hosting says web");
        if !web.prefix.is_empty() {
            assert_eq!(web.error, None);
            return web.prefix;
        }
    }
}

/// Someone let in over the tailnet only by `--tailnet-allow-identified` is
/// refused streams and previews, naming what each refusal is about; the
/// phone has no way to ask for either; the owner over the tailnet may.
/// Nothing the refused asked for connects.
#[test]
fn only_the_owner_opens_ports_and_the_phone_never_can() {
    let _counting = counting();
    let scratch = Scratch::new("owner");
    let tailscale = stand_in_tailscale(&scratch);
    let (tailnet, phone) = (free_port(), free_port());
    scratch.start(
        &[
            format!("--tailnet={tailnet}"),
            "--tailnet-allow-identified".into(),
            format!("--web={phone}"),
            "--web-local".into(),
        ],
        &[("GENTLE_SHELL_TAILSCALE", &tailscale)],
    );
    let echoing = stub(None, echo);

    tailnet_caller(&scratch, 8);
    let stranger = dial_tailnet(tailnet);
    let ports = "only this machine's owner may open its ports";
    for (message, about) in [
        (
            json!({"type": "tcp_open", "id": "t1", "port": echoing.port}),
            json!({"id": "t1"}),
        ),
        (
            json!({"type": "tcp_data", "stream": "s1", "data": "aGk="}),
            json!({"stream": "s1"}),
        ),
        (
            json!({"type": "tcp_close", "stream": "s1"}),
            json!({"stream": "s1"}),
        ),
        (
            json!({"type": "tcp_ack", "stream": "s1", "bytes": 1}),
            json!({"stream": "s1"}),
        ),
    ] {
        stranger.send(&message).unwrap();
        let mut expected = json!({"type": "error", "message": ports});
        expected
            .as_object_mut()
            .unwrap()
            .extend(about.as_object().unwrap().clone());
        assert_eq!(next(&stranger, "error"), expected, "{message}");
    }
    stranger
        .send(&json!({"type": "previews", "id": "p1"}))
        .unwrap();
    assert_eq!(
        next(&stranger, "error"),
        json!({"type": "error", "id": "p1",
            "message": "only this machine's owner may list its previews"})
    );

    // The phone: no API opens a port, and a session command stays one.
    let (local, _) = scratch.client();
    local.send(&relay::make_host(&[])).unwrap();
    let prefix = serving(&local);
    let phone = (phone, prefix.as_str());
    let tcp_open = json!({"type": "tcp_open", "id": "x", "port": echoing.port});
    assert_eq!(
        http(phone, "POST", "/api/tcp", &tcp_open),
        (404, json!({"error": "no such API"}))
    );
    assert_eq!(
        http(
            phone,
            "POST",
            "/api/command",
            &json!({"machine": "this", "session": "nope", "command": tcp_open}),
        ),
        (200, json!({"error": "there is no such session"}))
    );
    echoing.assert_accepted(0);

    // The owner over the tailnet may.
    tailnet_caller(&scratch, 7);
    let owner = dial_tailnet(tailnet);
    let stream = open(&owner, "o1", echoing.port);
    send(&owner, &stream, b"mine");
    assert_eq!(received(&owner, &stream, 4), b"mine");
}

/// The server on `port` among `machine`'s, if listed.
fn server_on(machine: &Value, port: u16) -> Option<Value> {
    machine["servers"]
        .as_array()
        .expect("servers is a list")
        .iter()
        .find(|server| server["port"] == port)
        .cloned()
}

/// A device hub: ready, and listing one emulator with why its simulators
/// couldn't be.
fn hub(mut socket: TcpStream) {
    let mut head = Vec::new();
    let mut chunk = [0u8; 1024];
    while !head.windows(4).any(|end| end == b"\r\n\r\n") {
        match socket.read(&mut chunk) {
            Ok(0) | Err(_) => return,
            Ok(read) => head.extend_from_slice(&chunk[..read]),
        }
    }
    let list = if head.starts_with(b"GET /api/devices?booted=1 ") {
        r#"{"simulators":[],"emulators":[{"id":"emulator-5554","name":"Pixel 9","booted":true}],
            "errors":[{"message":"xcrun: unable to find simctl"}]}"#
    } else {
        "{}"
    };
    let _ = write!(socket, "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{list}");
}

/// `api/previews` lists every machine of the host: this one, a machine
/// over SSH with what it serves (a titled stub page), one whose server is
/// too old to say, and one out of reach, each with why. The old one is
/// asked nothing.
#[test]
fn previews_list_every_machine_of_the_host() {
    let _probing = probing();
    let other = Scratch::new("pvbox");
    let host = Scratch::new("pvhost");
    let bin = host.0.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::os::unix::fs::symlink(SERVER, bin.join("gentle-shell-server")).unwrap();
    let log = bin.join("ssh.log");
    let ssh = bin.join("ssh");
    std::fs::write(
        &ssh,
        format!(
            "#!/bin/sh\necho \"$*\" >> '{log}'\nfor last; do :; done\n\
             case \"$*\" in\n\
               *me@legacy*)\n\
                 read -r hello || exit 1\n\
                 printf '%s\\n' '{{\"type\":\"hello\",\"version\":1}}'\n\
                 read -r list || exit 1\n\
                 printf '%s\\n' '{{\"type\":\"sessions\",\"sessions\":[]}}'\n\
                 while read -r unexpected; do echo \"unexpected relay: $unexpected\" >> '{log}'; done\n\
                 exit 0 ;;\n\
               *me@gone*) echo 'ssh: connect to host gone port 22: Connection refused' >&2; exit 255 ;;\n\
             esac\n\
             export GENTLE_SHELL_SERVER_DIR='{other}' GENTLE_SHELL_BIN='{agent}'\n\
             exec sh -c \"$last\"\n",
            log = log.display(),
            other = other.0.join("state").display(),
            agent = other.0.join("gentle-shell").display(),
        ),
    )
    .unwrap();
    // The login shell the server reads its search PATH from.
    let shell = bin.join("login-shell");
    std::fs::write(
        &shell,
        format!(
            "#!/bin/sh\nprintf '__GENTLE_PATH_START__%s__GENTLE_PATH_END__' '{}:/usr/bin:/bin'\n",
            bin.display()
        ),
    )
    .unwrap();
    for script in [&ssh, &shell] {
        executable(script);
    }
    let served = site();
    // The other machine's server, as its own account runs it, with a
    // session in this package's folder, where the site's process works: a
    // project of that machine's, so its previews list the site.
    let its_hub = stub(None, hub);
    let devices = other.0.join("app/devices");
    std::fs::create_dir_all(&devices).unwrap();
    let record = json!({"port": its_hub.port, "pid": 1}).to_string();
    std::fs::write(devices.join("hub.json"), record).unwrap();
    other.start(&[], &[]);
    let (session_client, _) = other.client();
    session_client
        .send(&relay::open(
            "project",
            std::env::current_dir().unwrap().to_str().unwrap(),
        ))
        .unwrap();
    assert_eq!(next(&session_client, "opened")["id"], "project");

    let phone = free_port();
    let path = PathBuf::from(format!("{}:/usr/bin:/bin", bin.display()));
    host.start(
        &[format!("--web={phone}"), "--web-local".into()],
        &[("PATH", &path), ("SHELL", &shell)],
    );
    let (client, _) = host.client();
    let entry = |name: &str| {
        json!({"name": name, "host": format!("me@{name}"), "port": 22,
            "fingerprint": format!("ssh://me@{name}")})
    };
    client
        .send(&relay::make_host(&[
            entry("box"),
            entry("legacy"),
            entry("gone"),
        ]))
        .unwrap();
    let prefix = serving(&client);
    let phone = (phone, prefix.as_str());

    let until = Instant::now() + Duration::from_secs(90);
    let answer = loop {
        let (status, answer) = http(phone, "GET", "/api/previews", &Value::Null);
        assert_eq!(status, 200, "{answer}");
        let machines = answer["machines"].as_array().expect("machines is a list");
        let ids: Vec<&Value> = machines.iter().map(|m| &m["machine"]).collect();
        if ids
            == [
                &json!("this"),
                &json!("ssh://me@box"),
                &json!("ssh://me@legacy"),
                &json!("ssh://me@gone"),
            ]
            // Its title comes in the background: asked again until it does.
            && server_on(&machines[1], served.port)
                .is_some_and(|found| found["title"] == "Remote Stub")
            && machines[1]["devices"]["read"] == true
            && machines[2]["error"] != Value::Null
            && machines[3]["error"] != Value::Null
        {
            break answer;
        }
        assert!(Instant::now() < until, "never listed: {answer}");
        std::thread::sleep(Duration::from_millis(200));
    };
    let machines = answer["machines"].as_array().unwrap();
    let remote = &machines[1];
    let mut fields: Vec<_> = remote.as_object().unwrap().keys().cloned().collect();
    fields.sort();
    assert_eq!(
        fields,
        ["devices", "error", "machine", "name", "servers"],
        "{remote}"
    );
    assert_eq!(
        (&remote["name"], &remote["devices"], &remote["error"]),
        (
            &json!("box"),
            // As its hub says: what runs, and what couldn't be listed.
            &json!({"port": its_hub.port, "read": true,
                "booted": [{"id": "emulator-5554", "name": "Pixel 9", "platform": "android"}],
                "error": "xcrun: unable to find simctl"}),
            &Value::Null
        ),
        "{remote}"
    );
    assert_eq!(server_on(remote, its_hub.port), None, "{remote}");
    let found = server_on(remote, served.port).unwrap();
    assert!(
        found["process"].as_str().is_some_and(|p| !p.is_empty()),
        "{found}"
    );
    // Named as that machine names it: what works in this package's folder
    // there, run by this test binary.
    let here = std::fs::canonicalize(std::env::current_dir().unwrap()).unwrap();
    let command = std::env::current_exe().unwrap();
    let command = command.file_name().unwrap().to_str().unwrap();
    assert!(
        found["name"]
            .as_str()
            .is_some_and(|name| name.ends_with("/crates/server")),
        "{found}"
    );
    assert_eq!(
        found,
        json!({"port": served.port, "title": "Remote Stub", "process": found["process"],
            "pid": std::process::id(), "name": found["name"],
            "folder": here.to_str().unwrap(),
            "project": here.ancestors().find(|dir| dir.join(".git").exists()).unwrap(),
            "command": command})
    );
    assert_eq!(
        machines[2],
        json!({"machine": "ssh://me@legacy", "name": "legacy", "servers": [],
            "devices": null, "error": "its gentle-shell-server is too old for previews"})
    );
    assert_eq!(
        machines[3],
        json!({"machine": "ssh://me@gone", "name": "gone", "servers": [],
            "devices": null, "error": "gone is not reachable"})
    );
    let said = std::fs::read_to_string(&log).unwrap();
    assert!(!said.contains("unexpected relay: {"), "{said}");
}

/// A port that closes while its answer still waits for the client, and
/// so stops taking what the client sends it, gets its answer to the
/// client whole; what the client sent is acknowledged all the same (and
/// dropped), and the stream's end says the port closed before taking it
/// all: a clean end, not a failure.
#[test]
fn a_port_that_closes_before_taking_everything_says_so_after_its_answer() {
    let _counting = counting();
    let scratch = Scratch::new("eclose");
    let (client, _) = scratch.client();
    let answering = stub(None, answer_and_close);
    let stream = open(&client, "o", answering.port);
    // One window, not acknowledged: the rest of the answer waits at the
    // server, behind it.
    let mut got = received(&client, &stream, WINDOW);
    assert_eq!(got.len(), WINDOW);
    wait_for("the port closed", || {
        answering.closed.load(Ordering::SeqCst) == 1
    });
    // An ack step at a time, each once the last was acknowledged: the
    // port's refusal (its reset) comes back between them, so a write
    // fails.
    let step = 64 * 1024;
    for _ in 0..4 {
        for _ in 0..step / CHUNK {
            send(&client, &stream, &[1u8; CHUNK]);
        }
        let message = next_on(&client);
        assert_eq!(
            message,
            json!({"type": "tcp_ack", "stream": stream, "bytes": step})
        );
    }
    ack(&client, &stream, WINDOW);
    let closed = loop {
        let message = next_on(&client);
        match data_of(&message, &stream) {
            Some(piece) => got.extend(piece),
            None => break message,
        }
    };
    assert!(got == pattern(0, LONG_ANSWER), "{} bytes", got.len());
    assert_eq!(
        closed,
        json!({"type": "tcp_closed", "stream": stream, "reason": relay::TCP_PORT_CLOSED_EARLY})
    );
}

/// A port that answers before reading all it is sent, and closes, gets its
/// answer to the client whole, then `tcp_closed`: what the client still
/// sends it is dropped, never the answer.
#[test]
fn a_port_that_answers_before_reading_everything_gets_its_answer_through() {
    let _counting = counting();
    let scratch = Scratch::new("early");
    let (client, _) = scratch.client();
    let answering = stub(None, early_answer);
    // A race: tried enough times to lose an answer when it can be lost.
    for round in 0..100 {
        let stream = open(&client, &format!("o{round}"), answering.port);
        // As the gateway passes on a chunked body: its head, then a line
        // at a time.
        send(
            &client,
            &stream,
            b"POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n",
        );
        for line in [&b"5\r\n"[..], b"hello\r\n", b"0\r\n", b"\r\n"] {
            send(&client, &stream, line);
        }
        let mut got = Vec::new();
        let closed = loop {
            let message = message_within(&client, Duration::from_secs(10))
                .unwrap_or_else(|| panic!("round {round}: the stream never closed"));
            if message["stream"] != stream.as_str() {
                continue;
            }
            match message["type"].as_str() {
                Some("tcp_data") => {
                    got.extend(BASE64.decode(message["data"].as_str().unwrap()).unwrap())
                }
                Some("tcp_closed") => break message,
                _ => {}
            }
        };
        assert!(
            got == EARLY_ANSWER,
            "round {round}: {:?} then {closed}",
            String::from_utf8_lossy(&got)
        );
    }
}
