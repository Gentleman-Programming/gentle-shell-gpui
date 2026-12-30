//! Another machine's ports, end to end: the relay's TCP streams
//! (`tcp_open`, `tcp_data`, `tcp_ack`, `tcp_close`) a server opens to its
//! own loopback for its machine's owner, each direction held to its window.
//! The "dev servers" are stub listeners on this machine.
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

/// A loopback port nothing listens on, nor on the three after it, from
/// 17500-19999: below every system's ephemeral range (Linux 32768-60999,
/// macOS 49152-65535), where port 0 and outgoing connections take theirs, so
/// none of those lands on it meanwhile, and apart from the other test files'
/// (gateway.rs 10000-12499, server.rs 20000-29999).
fn free_port() -> u16 {
    static CALLS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let call = CALLS.fetch_add(1, Ordering::SeqCst);
    let start = ((std::process::id() + call * 101) % 625) as u16;
    (0..625)
        .map(|step| 17_500 + (start + step * 7) % 625 * 4)
        .find(|port| (0..4).all(|at| TcpStream::connect(("127.0.0.1", port + at)).is_err()))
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

/// A stub listener: how many connections it took, and how many of them
/// ended (the other side closed them).
struct Stub {
    port: u16,
    accepted: Arc<AtomicUsize>,
    closed: Arc<AtomicUsize>,
}

impl Stub {
    /// It took exactly `expected` connections, checked once that many came
    /// or after two seconds: it counts each a moment after it is made.
    fn assert_accepted(&self, expected: usize) {
        let until = Instant::now() + Duration::from_secs(2);
        while self.accepted.load(Ordering::SeqCst) < expected && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(self.accepted.load(Ordering::SeqCst), expected);
    }
}

/// A stub on `port` serving each connection with `serve`.
fn stub_on(port: u16, serve: fn(TcpStream)) -> Stub {
    let listener = TcpListener::bind(("127.0.0.1", port)).unwrap();
    let counter = || Arc::new(AtomicUsize::new(0));
    let (accepted, closed) = (counter(), counter());
    let (taken, ended) = (accepted.clone(), closed.clone());
    std::thread::spawn(move || {
        for socket in listener.incoming() {
            let Ok(socket) = socket else { return };
            taken.fetch_add(1, Ordering::SeqCst);
            let ended = ended.clone();
            std::thread::spawn(move || {
                serve(socket);
                ended.fetch_add(1, Ordering::SeqCst);
            });
        }
    });
    Stub {
        port,
        accepted,
        closed,
    }
}

/// [`stub_on`] a [`free_port`].
fn stub(serve: fn(TcpStream)) -> Stub {
    stub_on(free_port(), serve)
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
        json!({"type": "tcp_opened", "id": id, "stream": stream})
    );
    stream
}

/// What a stream asked to `port` is refused with.
fn refused(client: &Connection, port: u16) -> Value {
    client
        .send(&json!({"type": "tcp_open", "id": "no", "port": port}))
        .unwrap();
    next(client, "error")
}

/// The refusal of `port`, one of this machine's own.
fn own_port(port: u16, code: &str, why: &str) -> Value {
    json!({"type": "error", "id": "no", "ownPort": code,
        "message": format!("port {port} can't be opened: {why}")})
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
    let scratch = Scratch::new("echo");
    let (client, hello) = scratch.client();
    assert!(plain::runs_tcp(&hello), "{hello}");
    let echoing = stub(echo);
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
            "message": "data must be base64 of 1 to 16384 bytes"})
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

/// This machine's own services' ports are refused, naming which one, whether
/// each listens there now or not (here all are off, and stubs have their
/// ports), and nothing is connected: the tailnet's, the agents', the pairing
/// host's, phone access's and the gateway's four.
#[test]
fn the_ports_of_this_machines_own_services_are_refused_saying_which() {
    let scratch = Scratch::new("own");
    let [tailnet, intercom, pairing, phone, gateway] = [(); 5].map(|()| free_port());
    let state = scratch.0.join("state");
    std::fs::create_dir_all(&state).unwrap();
    let private = std::os::unix::fs::PermissionsExt::from_mode(0o700);
    std::fs::set_permissions(&state, private).unwrap();
    for (file, saved) in [
        ("tailnet.json", json!({"enabled": false, "port": tailnet})),
        ("intercom.json", json!({"port": intercom, "machines": []})),
        (
            "host.json",
            json!({"enabled": false, "address": "127.0.0.1", "port": pairing}),
        ),
        (
            "web.json",
            json!({"enabled": false, "port": phone, "shareLinks": false, "gatewayPort": gateway}),
        ),
    ] {
        std::fs::write(state.join(file), saved.to_string()).unwrap();
    }
    let (client, _) = scratch.client();
    let links = "it is one of those links open through";
    for (port, code, why) in [
        (
            tailnet,
            "tailnet",
            "it is this server's own, for the tailnet",
        ),
        (
            intercom,
            "agents",
            "it is this server's own, for messages between agents",
        ),
        (
            pairing,
            "pairing",
            "it is this server's own, for devices that pair",
        ),
        (phone, "phone-access", "it is phone access's"),
        (gateway, "links", links),
        (gateway + 1, "links", links),
        (gateway + 2, "links", links),
        (gateway + 3, "links", links),
    ] {
        let there = stub_on(port, echo);
        assert_eq!(refused(&client, port), own_port(port, code, why));
        there.assert_accepted(0);
    }
}

/// The port of the desktop app's device hub, which asks nobody who they are,
/// is refused as its record says at each `tcp_open`; while that can't be read,
/// it could be any port's, so none opens.
#[test]
fn the_device_hubs_port_is_refused_as_recorded_at_each_open() {
    let scratch = Scratch::new("devhub");
    let (hub, other) = (stub(echo), stub(echo));
    let (client, _) = scratch.client();
    let before = open(&client, "before", hub.port);
    let record = scratch.0.join("app/devices/hub.json");
    std::fs::create_dir_all(record.parent().unwrap()).unwrap();
    std::fs::write(&record, json!({"port": hub.port, "pid": 1}).to_string()).unwrap();
    let devices = "it is the desktop app's device hub's";
    assert_eq!(
        refused(&client, hub.port),
        own_port(hub.port, "devices", devices)
    );
    open(&client, "other", other.port);
    std::fs::write(&record, "{\"port\":").unwrap();
    let unread = format!(
        "which port the desktop app's device hub has can't be read in {}",
        record.display()
    );
    for port in [hub.port, other.port] {
        assert_eq!(
            refused(&client, port),
            own_port(port, "devices-unread", &unread)
        );
    }
    hub.assert_accepted(1);
    other.assert_accepted(1);
    // One already open goes on.
    send(&client, &before, b"on");
    assert_eq!(received(&client, &before, 2), b"on");
    std::fs::remove_file(&record).unwrap();
    open(&client, "gone", hub.port);
}

/// A port that closes its connection ends the stream: what it sent first,
/// then `tcp_closed` saying so, and nothing after.
#[test]
fn a_stream_ends_when_its_port_closes_it() {
    let scratch = Scratch::new("bye");
    let (client, _) = scratch.client();
    let closing = stub(bye);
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
    let scratch = Scratch::new("drop");
    let echoing = stub(echo);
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
    let scratch = Scratch::new("cross");
    let echoing = stub(echo);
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
    let scratch = Scratch::new("stop");
    let echoing = stub(echo);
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

/// A port that isn't a whole number from 1 to 65535, one nothing answers on
/// and a field the message doesn't take (another address to connect to) are
/// refused exactly (a refusal names the session a message is about, as any
/// refusal does), none as one of this machine's own, and nothing is connected.
#[test]
fn stream_messages_with_odd_fields_are_refused() {
    let scratch = Scratch::new("odd");
    let echoing = stub(echo);
    let (client, _) = scratch.client();
    let port = "port must be a number from 1 to 65535";
    let only = "tcp_open accepts only type, id and port";
    let nothing = free_port();
    for (message, refusal) in [
        (
            json!({"type": "tcp_open", "id": "a", "port": 0}),
            json!({"type": "error", "id": "a", "message": port}),
        ),
        (
            json!({"type": "tcp_open", "id": "a", "port": nothing}),
            json!({"type": "error", "id": "a", "noAnswer": true,
                "message": format!("nothing answers on port {nothing} of this machine")}),
        ),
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
    let scratch = Scratch::new("stall");
    let stalled = stub(sit);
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
    let scratch = Scratch::new("window");
    let flooding = stub(flood);
    let echoing = stub(echo);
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

/// What the client sent before `tcp_close` still reaches a port slow to read
/// it, as with any connection closed after writing; then the stream ends.
#[test]
fn closing_a_stream_loses_nothing_sent_before() {
    let scratch = Scratch::new("tail");
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let (told, came) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        std::thread::sleep(Duration::from_secs(1));
        let mut all = Vec::new();
        let _ = socket.read_to_end(&mut all);
        told.send(all).unwrap();
    });
    let (client, _) = scratch.client();
    let stream = open(&client, "t", port);
    let data = pattern(0, WINDOW);
    for piece in data.chunks(CHUNK) {
        send(&client, &stream, piece);
    }
    client.send(&relay::tcp_close(&stream)).unwrap();
    let all = came.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(all == data, "{} of {} bytes came", all.len(), data.len());
    assert_eq!(
        next(&client, "tcp_closed"),
        json!({"type": "tcp_closed", "stream": stream, "reason": "closed"})
    );
}

/// An upload larger than the window to a port that reads late arrives
/// whole once it reads: the client sends as the server acknowledges, and
/// the stream is never cut.
#[test]
fn an_upload_larger_than_the_window_reaches_a_slow_port_whole() {
    let scratch = Scratch::new("upload");
    let sink = stub(slow_sink);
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
    let scratch = Scratch::new("overack");
    let echoing = stub(echo);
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
    let scratch = Scratch::new("cap");
    let echoing = stub(echo);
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

/// Dial the tailnet listener on loopback `port`, past `hello`, with the
/// server's.
fn dial_tailnet(port: u16) -> (Connection, Value) {
    let socket = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let connection = Connection::plain(Stream::Tcp(socket), "test".into()).unwrap();
    let hello = plain::greet(&connection, Duration::from_secs(10))
        .unwrap()
        .expect("hello");
    (connection, hello)
}

/// Someone let in over the tailnet only by `--tailnet-allow-identified` is
/// refused streams, naming what each refusal is about, nothing it asked for
/// connects, and its `hello` says nothing of them; the owner over the tailnet
/// may, and its `hello` says so.
#[test]
fn only_the_owner_opens_ports_and_is_told_so() {
    let scratch = Scratch::new("owner");
    let tailscale = stand_in_tailscale(&scratch);
    let tailnet = free_port();
    scratch.start(
        &[
            format!("--tailnet={tailnet}"),
            "--tailnet-allow-identified".into(),
        ],
        &[("GENTLE_SHELL_TAILSCALE", &tailscale)],
    );
    let echoing = stub(echo);

    tailnet_caller(&scratch, 8);
    let (stranger, hello) = dial_tailnet(tailnet);
    assert_eq!(hello.get("tcp"), None, "{hello}");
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
    echoing.assert_accepted(0);

    // The owner over the tailnet may.
    tailnet_caller(&scratch, 7);
    let (owner, hello) = dial_tailnet(tailnet);
    assert!(plain::runs_tcp(&hello), "{hello}");
    let stream = open(&owner, "o1", echoing.port);
    send(&owner, &stream, b"mine");
    assert_eq!(received(&owner, &stream, 4), b"mine");
}

/// A port that closes while its answer still waits for the client, and
/// so stops taking what the client sends it, still gets to the client what
/// this machine had of its answer. The reset drops what didn't fit in the
/// socket's receive buffer yet, as on a direct connection, and how much that
/// is depends on the system. What the client sent is acknowledged all the
/// same (and dropped), and the stream's end says the port closed before
/// taking it all: a clean end, not a failure.
#[test]
fn a_port_that_closes_before_taking_everything_says_so_after_its_answer() {
    let scratch = Scratch::new("eclose");
    let (client, _) = scratch.client();
    let answering = stub(answer_and_close);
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
    assert!(
        got.len() > WINDOW && got.len() <= LONG_ANSWER,
        "{} bytes",
        got.len()
    );
    assert!(got == pattern(0, got.len()), "in order, nothing missing");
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
    let scratch = Scratch::new("early");
    let (client, _) = scratch.client();
    let answering = stub(early_answer);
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
